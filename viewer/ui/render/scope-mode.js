import {MAX_INST,MAX_VECTOR_INST,geomBox,walk} from './geometry.js';
import { missingLayers } from './progressive.js';

const cap = Number.MAX_SAFE_INTEGER;
const capBig = BigInt(cap);
const add = (a, b) => Math.min(cap, a + b);

export function vectorByteBudget(memoryLimitMb) {
  const mib = 1024 * 1024;
  return Math.max(64 * mib, Math.min(256 * mib, Math.floor(memoryLimitMb * mib / 4)));
}

export function vectorBlockBytes({xy, ordinals, labels}) {
  // LLDB decodes each uint64 ordinal as a decimal string to preserve precision.
  let bytes = (xy?.byteLength ?? 0) + (ordinals?.byteLength ?? 8 * (ordinals?.length ?? 0));
  if (labels) for (const label of labels) bytes += label.byteLength;
  return bytes;
}

// Physical pages can contain several layers. As in the Rust inventory, use
// the entire page as an upper bound for each layer it touches.
function pageCounts(s, indices) {
  const counts = new Map();
  for (const [key, values] of s.physical ?? []) {
    for (const value of values) {
      // LLRC indexes physical pairs by page. An indexed layer map instead
      // supplies the page numbers as values.
      const indexed = typeof value === 'number';
      const li = indexed ? key : indices.get(String(value));
      const range = s.ranges?.[indexed ? value : key];
      if (!range || li == null) continue;
      const n = Math.max(0, Number(range[1]) - Number(range[0]) + 1);
      counts.set(li, add(counts.get(li) ?? 0, n));
    }
  }
  return counts;
}

// Exact per-layer counts from Wasm half-open [start, end, li] runs.
function runCounts(runs) {
  const counts = new Map();
  for (const [start, end, li] of runs) {
    if (li == null) continue;
    let n = 0;
    if (typeof start === 'bigint' || typeof end === 'bigint') {
      const diff = BigInt(end) - BigInt(start);
      if (diff <= 0n) continue;
      n = diff >= capBig ? cap : Number(diff);
    } else {
      n = Number(end) - Number(start);
      if (!(n > 0)) continue;
      if (n > cap) n = cap;
    }
    counts.set(li, add(counts.get(li) ?? 0, n));
  }
  return counts;
}

function ownLayerCounts(s, indices) {
  if (s.layerElements) return s.layerElements;
  if (Array.isArray(s.layerRuns)) return runCounts(s.layerRuns);
  return pageCounts(s, indices);
}

export function estimateScopeElements(scene, roots, maxDepth, isLayerShown, limit) {
  const indices = new Map(scene.layers.map(({ld}, i) => [String(ld), i]));
  const memo = new Map();
  let hasDiskRefs = false;
  function sum(rows) {
    let n = 0;
    for (const [li, count] of rows) if (isLayerShown(li)) n = add(n, count);
    return n;
  }
  function visit(si, remaining) {
    const s = scene.structs[si];
    if (!s || remaining === 0) return {count:0,visibleInstances:0};
    const key = remaining == null ? si : si + '/' + remaining;
    if (memo.has(key)) return memo.get(key);
    let visibleInstances = 0;
    let count = sum(ownLayerCounts(s, indices));
    if (!s.layerElements && s.virtualFlattens?.length) {
      const vstack = [...s.virtualFlattens];
      while (vstack.length) {
        const vf = vstack.pop();
        const donor = scene.structs[vf.donor];
        if (!donor) continue;
        count = add(count, sum(ownLayerCounts(donor, indices)));
        if (donor.virtualFlattens?.length) {
          for (const sub of donor.virtualFlattens) vstack.push(sub);
        }
      }
    }
    if (remaining == null || remaining >= 1) {
      if (s.refsOnDisk && (!s.diskLayers || Array.from(s.diskLayers).some(ld => {
        const li = typeof ld === 'number' ? ld : indices.get(String(ld));
        return li != null && isLayerShown(li);
      }))) {
        hasDiskRefs = true;
        if (remaining == null || remaining > 1) {
          count = add(count, sum(s.diskSubtreeElements ?? []));
        }
      }
    }
    if (remaining == null || remaining > 1) {
      const depth = remaining == null ? null : remaining - 1;
      function child(si, copies = 1) {
        const sub = visit(si,depth);
        count = add(count,sub.count * copies);
        visibleInstances = add(visibleInstances,sub.visibleInstances * copies);
      }
      const refs = s.refs ?? [];
      // Avoid allocating matrices for compact inventory SREFs.
      const packed = refs.srefs;
      if (packed) for (let i = 1; i < packed.length; i += 5) child(packed[i]);
      for (const r of refs.exceptions ?? refs) {
        child(r.s, (r.cols || 1) * (r.rows || 1));
      }
    }
    const result = {count, visibleInstances:add(visibleInstances, Number(count > 0))};
    memo.set(key, result);
    return result;
  }
  let count = 0, visibleInstances = 0;
  for (const si of roots) {
    const sub = visit(si,maxDepth);
    count = add(count,sub.count);
    visibleInstances = add(visibleInstances,sub.visibleInstances);
  }
  return { count, visibleInstances, hasDiskRefs, overLimit: count > limit };
}

export function vectorLimitReason(stats, structs, activePairs) {
  if (stats.instanceOverflow || stats.estimate.visibleInstances > MAX_VECTOR_INST) return 'instance_limit';
  if (stats.estimate.hasDiskRefs) {
    let refs = 0;
    for (const s of structs) {
      if (!s?.refsOnDisk || (s.diskLayers && !Array.from(s.diskLayers).some(ld=>activePairs.has(String(ld))))) continue;
      refs += s.refCount;
      if (refs > MAX_INST) return 'disk_refs';
    }
  }
  return null;
}

export function decideAtomicMode({ preference, scene, roots, maxDepth, isLayerShown, threshold,
  unsupportedBitmap, localRoot, inPlaceContext, estimate, vectorOverflow }) {
  if (maxDepth != null || localRoot != null || inPlaceContext || unsupportedBitmap)
    return 'vectors';
  if (preference === 2 || vectorOverflow) return 'coverage';
  if (preference === 1) return 'vectors';
  const stats = estimate ?? estimateScopeElements(scene, roots, maxDepth, isLayerShown, threshold);
  return stats.hasDiskRefs || stats.count > threshold ? 'coverage' : 'vectors';
}

export function sameVectorScope(a, b) {
  return !!a && !!b && ['recordingId','revision','generation','mode','root','maxDepth','threshold']
    .every(k => a[k] === b[k]);
}

export function canReuseVectors(scene, key, shown) {
  return !!(scene?.vectorScopeComplete || scene?.vectorReusable) && !scene.coverage &&
    sameVectorScope(scene.vectorScope, key) && !missingLayers(scene.slots, shown).length;
}

// Whole-scope vectors can still be cheap when a small set of cells is
// repeated many times. Keep the full-scope circuit breakers in force.
export function fitsZoomedVectors(scene, roots, area, shown, limit) {
  if (!roots.some(id=>{
    const b=geomBox(scene.structs[id]);
    return b && (b[2]-b[0]>4*(area[2]-area[0]) || b[3]-b[1]>4*(area[3]-area[1]));
  })) return false;
  const indices=new Map(scene.layers.map(({ld},i)=>[String(ld),i]));
  let unique=0, placed=0;
  const counts=new Map();
  for(const s of scene.structs) if(s) {
    let n=0;
    for(const [li,count] of ownLayerCounts(s,indices)) if(shown(li)) n=add(n,count);
    unique=add(unique,n);
    if(unique>limit) return false;
    counts.set(s.node,n);
  }
  walk(scene.structs,roots,1,area,{
    noLod:true,inst(id){placed+=counts.get(id)??0;},box(){},onTruncate(){placed=Infinity;}
  },false,Math.min(20000,limit));
  return placed>0 && placed<=limit;
}
