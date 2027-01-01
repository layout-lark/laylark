// Pure progressive rendering, coarse-to-fine preview, and open-progress formatting helpers.

export const COARSE_WEB_ELEMENT_THRESHOLD = 4000;

export function shouldUseCoarsePass({
  requestedBitmap = false,
  activeLayers = 0,
  totalLayers = 0,
  hasInventory = false,
  refsOnDisk = false,
  localRoot = null,
  desktop = false,
  preference = 0,
  unsupportedBitmap = false,
  estimatedElements = null
} = {}) {
  if (localRoot != null || activeLayers <= 0) return false;
  if (requestedBitmap) {
    if (!desktop && !refsOnDisk && estimatedElements != null && estimatedElements < COARSE_WEB_ELEMENT_THRESHOLD) {
      return false;
    }
    if (activeLayers >= 4) return true;
    if (hasInventory && (refsOnDisk || totalLayers >= 4)) return true;
  }
  if (desktop && preference === 0 && hasInventory && !unsupportedBitmap && activeLayers >= 4) {
    return true;
  }
  return false;
}

export function chooseCoarseStep({ activeLayers = 0, totalLayers = 0, refsOnDisk = false } = {}) {
  if (refsOnDisk || activeLayers >= 32 || totalLayers >= 32) return 4;
  return 4;
}

export function alignDimension(size, step = 1) {
  const n = Math.max(1, Math.round(Number(size) || 1));
  const s = Number.isInteger(step) && step > 1 ? step : 1;
  if (s <= 1) return n;
  return Math.max(s, Math.ceil(n / s) * s);
}

const LAYER_PACKET_KINDS = ['ready', 'reduce', 'cancelled', 'error', 'unsupported'];
const LAYER_PACKET_DONE = 255;

export function decodeLayerPacket(raw) {
  let bytes = null;
  if (raw instanceof Uint8Array) bytes = raw;
  else if (raw instanceof ArrayBuffer) bytes = new Uint8Array(raw);
  else if (ArrayBuffer.isView(raw)) bytes = new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength);
  if (!bytes || bytes.byteLength < 16) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const index = view.getUint32(0, true);
  const kindCode = view.getUint32(4, true);
  const step = view.getUint32(8, true);
  const flags = view.getUint32(12, true);
  const payload = bytes.subarray(16);
  if (kindCode === LAYER_PACKET_DONE) {
    if (payload.byteLength !== 0 || step !== 0 || (flags !== 0 && flags !== 1)) return null;
    return { kind: 'done', expectedCount: index, cancelled: (flags & 1) !== 0, payload };
  }
  if (kindCode === 6) {
    if (!index || step || flags) return null;
    const packets = [];
    let offset = 16;
    while (offset + 4 <= bytes.length) {
      const length = view.getUint32(offset,true);
      offset += 4;
      if (length < 36 || offset + length > bytes.length || view.getUint32(offset+4,true) !== 5) return null;
      const partial = decodeLayerPacket(bytes.subarray(offset,offset+length));
      if (!partial) return null;
      packets.push(partial);
      offset += length;
    }
    return offset === bytes.length && packets.length === index ? {kind:'partial_batch',packets} : null;
  }
  if (kindCode === 5) {
    if (bytes.length < 36 || !step || flags !== 1) return null;
    const attempt = view.getUint32(16, true);
    const area = [20,24,28,32].map(i => view.getInt32(i, true));
    if (!attempt || area[0] >= area[2] || area[1] >= area[3]) return null;
    return {index, kind:'partial', step, bitmap:true, attempt, area, payload:bytes.subarray(36)};
  }
  const kind = LAYER_PACKET_KINDS[kindCode];
  if (!kind) return null;
  if (kind === 'ready') {
    if (step && flags === 3 && !payload.length) return {index,kind,step,bitmap:true,streamed:true,payload};
    if (step === 0 || (flags !== 0 && flags !== 1)) return null;
  } else {
    if (step !== 0 || flags !== 0) return null;
    if ((kind === 'reduce' || kind === 'cancelled') && payload.byteLength !== 0) {
      return null;
    }
  }
  return {
    index,
    kind,
    step,
    bitmap: (flags & 1) !== 0,
    payload
  };
}

export function normalizeDesktopPathKey(raw, isWindows = false) {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  if (!trimmed) return '';
  if (isWindows) {
    let s = trimmed.replace(/\//g, '\\');
    if (/^\\\\\?\\unc\\/i.test(s)) s = '\\\\' + s.slice(8);
    else if (s.startsWith('\\\\?\\')) s = s.slice(4);
    let prefix = '';
    let rest = s;
    let isAbs = false;
    if (s.startsWith('\\\\')) {
      const parts = s.slice(2).split('\\').filter(Boolean);
      if (parts.length >= 2) {
        prefix = '\\\\' + parts[0] + '\\' + parts[1];
        rest = parts.slice(2).join('\\');
      } else {
        prefix = '\\\\';
        rest = s.slice(2);
      }
      isAbs = true;
    } else if (/^[a-zA-Z]:/.test(s)) {
      prefix = s.slice(0, 2);
      const tail = s.slice(2);
      isAbs = tail.startsWith('\\');
      rest = tail.replace(/^\\+/, '');
    } else if (s.startsWith('\\')) {
      isAbs = true;
      rest = s.slice(1);
    }
    const stack = [];
    for (const seg of rest.split('\\')) {
      if (!seg || seg === '.') continue;
      if (seg === '..') {
        if (stack.length && stack[stack.length - 1] !== '..') stack.pop();
        else if (!isAbs) stack.push('..');
      } else {
        stack.push(seg);
      }
    }
    let out = prefix;
    if (isAbs) {
      if (!prefix.startsWith('\\\\') || stack.length) out += '\\';
      out += stack.join('\\');
    } else {
      out += stack.join('\\');
    }
    return out.toLowerCase();
  }
  const isAbs = trimmed.startsWith('/');
  const stack = [];
  for (const seg of trimmed.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (stack.length && stack[stack.length - 1] !== '..') stack.pop();
      else if (!isAbs) stack.push('..');
    } else {
      stack.push(seg);
    }
  }
  if (isAbs) return stack.length ? '/' + stack.join('/') : '/';
  return stack.join('/');
}

export function sameDesktopPathKey(a, b, isWindows = false) {
  const keyOf = (v) => {
    if (!v) return '';
    if (typeof v === 'object') {
      if (typeof v.pathKey === 'string' && v.pathKey.length) return v.pathKey;
      if (typeof v.path === 'string') return normalizeDesktopPathKey(v.path, isWindows);
      return '';
    }
    return normalizeDesktopPathKey(v, isWindows);
  };
  const ka = keyOf(a);
  const kb = keyOf(b);
  return ka.length > 0 && ka === kb;
}

export function planProgressivePasses(opts = {}) {
  if (shouldUseCoarsePass(opts)) {
    return [
      { step: chooseCoarseStep(opts), coarse: true },
      { step: 1, coarse: false }
    ];
  }
  return [{ step: 1, coarse: false }];
}

// The wire stamp is synthetic for parallel desktop jobs. This identity
// belongs to the client and survives a same-grid subset fetch.
export function sameScope(a,b) {
  return !!a && !!b && ['recordingId','revision','generation','mode','root','submission','context','maxDepth','threshold']
    .every(key=>a[key]===b[key]);
}

export function expandedGrid({cx,cy,s,dpr,width,height}, step=1, pool=null, previous=null, surround=false, outerLimit=256*1024*1024) {
  const pan=previous && previous.s===s && previous.dpr===dpr;
  if (pan) step=previous.alignStep;
  if (surround) step=Math.max(step,4);
  const W=alignDimension(width*dpr), H=alignDimension(height*dpr);
  const tight=pool && (pool.bytes*1.5625 + W*H*2 > pool.limit);
  const pad=n=>surround ? alignDimension(16,step) : tight ? 0 : Math.ceil(n/8/step)*step;
  const centerW=alignDimension(W,step)+2*pad(W),centerH=alignDimension(H,step)+2*pad(H);
  let sideW=surround ? alignDimension(W,step) : 0, sideH=surround ? alignDimension(H,step) : 0;
  // Allow for a partial world tile at each leading edge.
  const limit=Math.min(pool?.limit ?? Infinity,outerLimit);
  // Both passes share the extent. The fine grid has the most tiles.
  const tooLarge=(w,h)=>(Math.ceil(w/256)+1)*(Math.ceil(h/256)+1)>4096 || w*h*2>limit;
  while (tooLarge(centerW+2*sideW,centerH+2*sideH) &&
         (sideW || sideH)) {
    sideW=Math.floor(sideW/(2*step))*step;
    sideH=Math.floor(sideH/(2*step))*step;
  }
  const w=centerW+2*sideW,h=centerH+2*sideH;
  // Odd display sizes and even coarse grids require a half-pixel correction.
  const grid={cx:cx+((w-W)%2)/(2*s*dpr),cy:cy+((h-H)%2)/(2*s*dpr),s,dpr,w,h,W,H,alignStep:step};
  if (surround) grid.center=[sideW,sideH,sideW+centerW,sideH+centerH];
  // Tile phase includes half the device extent. Keep its change step-aligned
  // and snap the overscan window relative to the original wire center.
  if (pan && (w-previous.w)%(2*step)===0 && (h-previous.h)%(2*step)===0) {
    const anchor=previous.anchor??[previous.cx,previous.cy];
    const rawOffset=[(anchor[0]-grid.cx)*s*dpr,(anchor[1]-grid.cy)*s*dpr];
    const offset=rawOffset.map(v=>tight && !surround ? Math.round(v) : Math.round(v/step)*step);
    if (offset.every(v=>Number.isFinite(v) && Math.abs(v)<2**30)) {
      grid.anchor=anchor;
      grid.offset=offset;
      grid.cx=anchor[0]-offset[0]/(s*dpr);
      grid.cy=anchor[1]-offset[1]/(s*dpr);
    }
  }
  return grid;
}

export function containsGrid(grid,{cx,cy,s,dpr,width,height},halo=3) {
  if (!grid || s!==grid.s || dpr!==grid.dpr) return false;
  const W=alignDimension(width*dpr), H=alignDimension(height*dpr);
  const [x,y]=grid.center ?? [0,0];
  return (grid.w-W)/2-x-Math.abs((cx-grid.cx)*s*dpr)>=halo &&
    (grid.h-H)/2-y-Math.abs((cy-grid.cy)*s*dpr)>=halo;
}

export function missingLayers(slots, shown) {
  const missing=[];
  slots.forEach(({status},li)=>{ if (status==='missing' && shown(li)) missing.push(li); });
  return missing;
}

// Private slots are replaced, never mutated. A snapshot remains immutable
// throughout refinement, cancellation or a fetch of newly visible layers.
export function createLayerFrameBuffer(count, defaultTarget='vectors', previous=null) {
  const empty=()=>({status:'missing',set:{begin:{target:defaultTarget},blocks:[]}});
  const slots=Array.from({length:count},(_,li)=>previous?.[li] ?? empty());
  return {
    setLayer(li,set,coarse=false) {
      if (li<0 || li>=count) return;
      const preview=coarse || set.begin.preview || set.begin.step>1;
      slots[li]={set,status:preview ? 'preview' : set.blocks.length ? 'ready' : 'ready-empty'};
    },
    reduce(li,partialLocal=false,unsupported) {
      slots[li]={set:slots[li].set,status:'reduced',partialLocal,...(unsupported && {unsupported})};
    },
    getLayer:li=>slots[li].set,
    snapshot:()=>slots.slice(),
    snapshotSets:()=>slots.map(slot=>slot.set),
    hasContent:()=>slots.some(slot=>slot.set.blocks.length),
    filledCount:()=>slots.filter(slot=>slot.status!=='missing').length,
    layerCount:count
  };
}

// Transport order only. Style passes and the original scene indices stay intact.
export function visibleFirst(active, entries, visibility) {
  const remaining = new Set(active), ordered = [];
  entries.forEach((entry, i) => {
    if (visibility[i]) for (const li of entry.layers) if (remaining.delete(li)) ordered.push(li);
  });
  return ordered.concat([...remaining]);
}

export function sameGrid(a, b) {
  return !!a && !!b && ['cx','cy','s','dpr','w','h','W','H'].every(k => a[k] === b[k]);
}

// Intersect actual reported areas, since a fallback can use a different
// sample lattice from another layer in the same batch.
function checkedAreas(active, finished, partials, center) {
  const pending = [];
  for (const li of active()) {
    if (finished.has(li)) continue;
    const layer = partials.get(li);
    if (!layer?.tiles.length) return [];
    pending.push(layer);
  }
  // The common path has one world lattice across all layers. Reuse the
  // arrival and staging indices instead of rebuilding them every frame.
  if (pending.length && pending.every(p => p.aligned && p.step === pending[0].step)) {
    const first = pending[0];
    return first.tiles.filter(t=>pending.every(p=>p.staged.has(t.key))).map(t=>t.area);
  }
  let rects = [center];
  for (const {tiles} of pending) {
    const next = [];
    for (const [a,b,c,d] of rects) for (const {area:[x,y,r,t],pending} of tiles) {
      if (pending) continue;
      if (x<c && y<d && r>a && t>b)
        next.push([Math.max(a,x),Math.max(b,y),Math.min(c,r),Math.min(d,t)]);
    }
    if (!next.length) return [];
    rects = next;
  }
  return rects;
}

export function createCoveragePreview({base, backdrop = base, current, paint, restore, release, active, center,
  paused = () => false, upload, contextLost = () => false, unified = false, coarse = false, focus}) {
  const tileLayers = base?.tileLayers.slice() ?? [];
  const partials = new Map(), finished = new Set();
  const visible = new Map(), outer = [];
  // Keep the coarse grid under an interrupted fine pass, without accumulating
  // a chain of older projections across successive pans.
  if (backdrop?.backdrop) backdrop = unified && backdrop.backdrop.coarse
    ? backdrop : {...backdrop, backdrop:null};
  let raf, retries = 0, painted = null, signature, closed = false;
  let drained, dirty = false, outerHead = 0;
  const queued = () => visible.size || outerHead < outer.length;
  const approximate = new Set();
  function stop() {
    closed = true;
    if (raf != null) cancelAnimationFrame(raf);
    drained?.();
  }
  function apply({li,attempt,area,blocks,step,set}) {
    if (!area) {
      dirty = true;
      if (set?.begin.step > 1 || !set) approximate.add(li);
      else approximate.delete(li);
      // Streamed Ready reuses these very arrays. Keep them per tile so a
      // terminal cannot force paint() to upload the entire backlog at once.
      if (set?.blocks.tileParts && partials.has(li)) return;
      finished.add(li);
      if (!set?.areas) partials.delete(li);
      else finished.delete(li);
      if (set?.begin.target === 'tiles') {
        if (!set.areas) tileLayers[li] = set.blocks;
      } else tileLayers[li] = base?.tileLayers[li];
      return;
    }
    if (finished.has(li)) return;
    let layer = partials.get(li);
    if (!layer || attempt > layer.attempt) {
      if (layer) retries++;
      layer = {attempt,step,aligned:unified,tiles:[],received:new Set(),staged:new Set(),readyCount:0};
      partials.set(li,layer);
      tileLayers[li] = undefined;
    }
    if (attempt !== layer.attempt || step !== layer.step) return;
    if (step > 1) approximate.add(li);
    else approximate.delete(li);
    const inView = !focus || (area[0]<focus[2] && area[1]<focus[3] && area[2]>focus[0] && area[3]>focus[1]);
    const key = String(area);
    const tile = {area,blocks,key,pending:!!upload && !!blocks.length};
    layer.received.add(key);
    if (!tile.pending) { layer.staged.add(key); layer.readyCount++; }
    layer.tiles.push(tile);
    dirty ||= inView;
    if (!tile.pending) return;
    const task = {li,layer,tile};
    if (!inView) {
      if (coarse) outer.push(task); // Fine surround stays compact until needed.
    }
    else {
      if (!visible.has(key)) visible.set(key,[]);
      visible.get(key).push(task);
    }
  }
  function snapshot(freeze) {
    // Navigation must not turn a pending upload into a synchronous draw.
    const completedTiles = center ? checkedAreas(active,finished,partials,center) : null;
    const masked = backdrop && center && !coarse;
    if (masked && !completedTiles.length && !freeze) return;
    const state = masked ? [completedTiles, retries] :
      [completedTiles, [...finished], Array.from(partials, ([li,p])=>[li,p.attempt,p.readyCount])];
    const next = JSON.stringify(state);
    if (next === signature && !freeze) return;
    const groups = [], deferred = [];
    for (const [li,{tiles}] of partials) {
      let i = 0;
      for (const tile of tiles) {
        if (tile.pending) {
          if (freeze) (deferred[li] ??= []).push(tile);
          continue;
        }
        (groups[i++] ??= [])[li] = tile.blocks;
      }
    }
    const replaced = new Set(partials.keys());
    tileLayers.forEach((blocks,li) => { if (blocks) replaced.add(li); });
    const layers = tileLayers.slice();
    const preview = coarse || approximate.size > 0;
    if (!freeze) paint(layers, groups, completedTiles, backdrop, replaced, preview);
    painted = {tileLayers:layers, partialGroups:groups, deferred, completedTiles, backdrop, replaced, coarse:preview, streamingCoarse:coarse};
    signature = next;
  }
  function frame() {
    raf = null;
    if (closed || paused()) return;
    if (!current()) { drained?.(); return; }
    if (queued()) {
      const start = performance.now();
      // Group uploads by area. Prioritize fully received visible tiles, then
      // other visible layers. Outer work proceeds whenever the queue allows.
      const waiting = center && visible.size ? active().filter(li=>!finished.has(li)) : [];
      const order = [], incomplete = [];
      for (const key of visible.keys()) {
        const complete = waiting.every(li=>partials.get(li)?.received.has(key));
        (complete ? order : incomplete).push(key);
      }
      order.push(...incomplete);
      let at = 0;
      while (queued()) {
        const key = order[at];
        const group = visible.get(key);
        const {li,layer,tile} = group ? group.pop() : outer[outerHead++];
        if (group && !group.length) { visible.delete(key); at++; }
        if (partials.get(li) !== layer) continue;
        // A full pool can still draw a visible tile transiently. Speculative
        // tiles must actually be resident before they can join a frozen frame.
        if (upload(tile.blocks,tile.area,!group) !== false || (group && !contextLost())) {
          tile.pending = false;
          layer.staged.add(tile.key);
          layer.readyCount++;
          dirty ||= !!group;
        }
        if (performance.now()-start >= 5) break;
      }
    }
    if (dirty) snapshot(false);
    dirty = false;
    if (!visible.size) {
      drained?.();
      drained = null;
    }
    if (queued()) refresh();
    else outer.length = outerHead = 0;
  }
  function refresh() {
    if (closed || paused() || raf != null || (!dirty && !queued())) return;
    raf = requestAnimationFrame(frame);
  }
  return {
    wantsTiles: () => !closed,
    refresh,
    drain() {
      if (!closed && visible.size) return new Promise(resolve=>{ drained=resolve; refresh(); });
    },
    stagePartial(li, attempt, area, blocks, step) {
      if (closed) return;
      apply({li,attempt,area,blocks,step});
      refresh();
    },
    stage(li, set) {
      if (closed) return;
      apply({li,set});
      refresh();
    },
    freeze() {
      if (closed) return null;
      if (unified) snapshot(true);
      if (!painted) return null;
      stop();
      return painted;
    },
    close(committed = false) {
      if (closed) return;
      stop();
      release?.();
      if (painted && !committed) restore();
    }
  };
}

export function intersectArea([x,y,r,t], [a,b,c,d]) {
  return Math.max(0,Math.min(c,r)-Math.max(a,x)) * Math.max(0,Math.min(d,t)-Math.max(b,y));
}

export function tileProgress(covered, count, focus = null) {
  const layers = new Map();
  const full = intersectArea(covered,covered);
  const center = focus ? intersectArea(covered,focus) : full, outer = full-center;
  let centerDone = 0, outerDone = 0;
  return {
    get done() { return centerDone + outerDone; },
    get centerDone() { return centerDone; },
    get outerDone() { return outerDone; },
    total: full * count, centerTotal: center * count, outerTotal: outer * count,
    tile(li, attempt, rect) {
      let layer = layers.get(li);
      if (layer?.finished || attempt < layer?.attempt) return;
      if (!layer || attempt > layer.attempt) {
        centerDone -= layer?.center ?? 0;
        outerDone -= layer?.outer ?? 0;
        layer = {attempt,center:0,outer:0,seen:new Set()};
        layers.set(li,layer);
      }
      const key = String(rect);
      if (layer.seen.has(key)) return;
      layer.seen.add(key);
      const area = intersectArea(rect,covered);
      const inside = focus ? intersectArea(rect,focus) : area;
      const dc = Math.min(center-layer.center,inside);
      const dx = Math.min(outer-layer.outer,area-inside);
      layer.center += dc;
      layer.outer += dx;
      centerDone += dc;
      outerDone += dx;
    },
    finish(li) {
      const layer = layers.get(li);
      centerDone += center - (layer?.center ?? 0);
      outerDone += outer - (layer?.outer ?? 0);
      layers.set(li,{finished:true,center,outer});
    }
  };
}

export function formatByteCount(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n < 0) return '';
  if (n < 1024) return Math.round(n) + ' B';
  if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KiB';
  if (n < 1024 * 1024 * 1024) return (n / (1024 * 1024)).toFixed(1) + ' MiB';
  return (n / (1024 * 1024 * 1024)).toFixed(2) + ' GiB';
}

export function isMemoryLimitDiagnostic(diag) {
  if (!diag || typeof diag !== 'object') return false;
  return diag.error_code === 'memory_limit' || diag.memory_limit === true || diag.code === 'limit:memory';
}

export function formatMemoryLimitMessage(diag, t) {
  const zh =
    (typeof diag?.hint_zh === 'string' && diag.hint_zh.trim()) ||
    '当前设计超出浏览器 WebAssembly 内存预算，建议使用桌面版 Laylark Desktop 打开（支持流式分页落盘）。';
  const en =
    (typeof diag?.hint_en === 'string' && diag.hint_en.trim()) ||
    'This design exceeded the browser WebAssembly memory budget. Open it in Laylark Desktop for disk-backed streaming support.';
  const limit = Number(diag?.limit_bytes);
  const suffix = Number.isFinite(limit) && limit > 0 ? ` (${formatByteCount(limit)})` : '';
  return t(zh, en) + suffix;
}

export function formatRuntimeFailureMessage(error, t) {
  const code = typeof error?.code === 'string' ? error.code : '';
  const raw = String(error?.message ?? error ?? '');
  if (code === 'WASM_START_TIMEOUT' || /Runtime startup timed out|运行时启动超时/i.test(raw)) {
    return t(
      'WebAssembly 运行时启动超时，工作线程已重启（请检查网络后重试）',
      'Runtime startup timed out · worker restarted'
    );
  }
  if (code === 'EVAL_TIMEOUT' || /Evaluation timed out|求值超时/i.test(raw)) {
    return t(
      '求值超时，工作线程已重启（请点击重试）',
      'Evaluation timed out · worker restarted'
    );
  }
  if (
    code === 'WASM_LOAD' ||
    /Failed to (?:fetch|load) Wasm|Missing local Wasm|WebAssembly worker failed to start|WebAssembly runtime failed to load|运行时加载失败/i.test(
      raw
    )
  ) {
    return raw.startsWith('WebAssembly') || raw.includes('运行时加载失败')
      ? raw
      : t(`WebAssembly 运行时加载失败：${raw}`, `WebAssembly runtime failed to load: ${raw}`);
  }
  return null;
}

export function classifySourceOnlyState(state) {
  const msg = String(state?.message ?? '');
  const code = typeof state?.code === 'string' ? state.code : '';
  const diags = Array.isArray(state?.diagnostics) ? state.diagnostics : [];
  const asm = state?.assembly ?? null;
  const missing = Array.isArray(asm?.missing_mounts) ? asm.missing_mounts : [];
  const missingNets = Array.isArray(asm?.missing_netlists) ? asm.missing_netlists : [];

  if (code === 'WASM_START_TIMEOUT' || /Runtime startup timed out|运行时启动超时/i.test(msg)) {
    return { kind: 'wasm-start-timeout', retryable: true, isInfra: true };
  }
  if (
    code === 'WASM_LOAD' ||
    /Failed to (?:fetch|load) Wasm|Missing local Wasm|WebAssembly worker failed to start|WebAssembly runtime failed to load|WebAssembly\.compile|CompileError|运行时加载失败/i.test(
      msg
    )
  ) {
    return { kind: 'wasm-load', retryable: true, isInfra: true };
  }
  if (code === 'EVAL_TIMEOUT' || /Evaluation timed out|求值超时/i.test(msg)) {
    return { kind: 'eval-timeout', retryable: true, isInfra: true };
  }
  if (state?.isMemoryLimit || code === 'limit:memory' || diags.some((d) => isMemoryLimitDiagnostic(d))) {
    return { kind: 'memory-limit', retryable: true, isInfra: true };
  }

  const hasDepDiag =
    diags.some((d) => d?.code === 'E4-9' || d?.code === 'E14-1') ||
    missing.some((m) => !!m?.from_diagnostic) ||
    missingNets.some((n) => !!n?.from_diagnostic);
  const hasOtherLangDiag = diags.some(
    (d) => typeof d?.code === 'string' && /^E\d+-\d+$/.test(d.code) && d.code !== 'E4-9' && d.code !== 'E14-1'
  );
  const hasExplicitMessage = msg.trim().length > 0;

  if (missing.length > 0 || missingNets.length > 0) {
    if (hasDepDiag || !hasExplicitMessage) {
      return { kind: 'missing-deps', retryable: false, isInfra: false };
    }
    return { kind: 'eval-error', retryable: !hasOtherLangDiag, isInfra: !hasOtherLangDiag };
  }

  if (code === 'WORKER_ERROR' || /WebAssembly worker|Wasm instance replaced/i.test(msg)) {
    return { kind: 'eval-error', retryable: true, isInfra: true };
  }
  return { kind: 'source-only', retryable: false, isInfra: false };
}

export function describeSourceOnlyCard(state, { canPick = false, canRetry = false, readonly = false } = {}, t) {
  const cls = classifySourceOnlyState(state);
  const asm = state?.assembly ?? null;
  const missing = Array.isArray(asm?.missing_mounts) ? asm.missing_mounts : [];
  const missingNets = Array.isArray(asm?.missing_netlists) ? asm.missing_netlists : [];
  const showRetry = cls.retryable && canRetry;

  if (cls.kind === 'wasm-start-timeout') {
    return {
      ...cls,
      showMissingDeps: false,
      showRetry,
      title: t('Wasm 运行时启动超时', 'WebAssembly Startup Timed Out'),
      description: t(
        '浏览器下载或编译 WebAssembly 运行时超时，后台工作线程已重启。请检查网络连接后点击下方「重试」。',
        'Downloading or compiling the WebAssembly runtime timed out and the worker was restarted. Check your connection and click Retry.'
      )
    };
  }
  if (cls.kind === 'wasm-load') {
    return {
      ...cls,
      showMissingDeps: false,
      showRetry,
      title: t('Wasm 运行时加载失败', 'WebAssembly Runtime Failed to Load'),
      description: t(
        '无法加载或初始化 WebAssembly 运行时，请检查网络连接或浏览器兼容环境后点击下方「重试」。',
        'Could not load or initialize the WebAssembly runtime. Check your network or browser environment and click Retry.'
      )
    };
  }
  if (cls.kind === 'eval-timeout') {
    return {
      ...cls,
      showMissingDeps: false,
      showRetry,
      title: t('运行超时', 'Evaluation Timed Out'),
      description: t(
        '版图求值或渲染超时，后台工作线程已重启。可点击下方「重试」重新运行当前设计。',
        'Layout evaluation timed out and the worker was restarted. Click Retry below to run again.'
      )
    };
  }
  if (cls.kind === 'memory-limit') {
    return {
      ...cls,
      showMissingDeps: false,
      showRetry,
      title: t('超出浏览器内存上限', 'Browser Memory Limit Exceeded'),
      description: t(
        '当前设计超出浏览器 WebAssembly 内存预算，建议改用原生桌面版 Laylark Desktop 打开，或点击「重试」。',
        'This design exceeded the browser WebAssembly memory budget. Open it in Laylark Desktop or click Retry.'
      )
    };
  }
  if (cls.kind === 'eval-error') {
    return {
      ...cls,
      showMissingDeps: false,
      showRetry,
      title: t('求值失败', 'Evaluation Failed'),
      description: readonly
        ? t(
            '当前只读会话未能完成版图求值，具体错误见下方说明。',
            'This read-only session could not finish layout evaluation. See the error details below.'
          )
        : t(
            '源码与诊断信息已加载到左侧「源码与问题」面板，修复并保存后将自动重新渲染。',
            'Source and diagnostics are loaded in the Source & Problems panel. Fix and save to render.'
          )
    };
  }
  if (cls.kind === 'missing-deps') {
    const title =
      missing.length > 0 && missingNets.length > 0
        ? t('缺少挂载目录与网表文件', 'Missing Mounts & Netlists')
        : missing.length > 0
          ? t('缺少挂载槽位目录', 'Missing Mount Directories')
          : t('缺少网表文件', 'Missing Netlist Files');
    return {
      ...cls,
      showMissingDeps: true,
      showRetry: false,
      title,
      description: canPick
        ? t(
            '源码已加载到左侧编辑器。请从已登记资源库一键手动选择或浏览本地路径（@slot 不会自动静默绑定），选定后将自动重新求值并渲染版图。',
            'Source is loaded in the editor. Select a registered root or browse a local path (@slots are never auto-bound) to evaluate and render the layout.'
          )
        : t(
            '源码已加载，但当前只读会话缺少以下外部依赖，无法渲染版图。',
            'Source is loaded, but this read-only session is missing required external inputs.'
          )
    };
  }
  return {
    ...cls,
    showMissingDeps: false,
    showRetry: false,
    title: t('仅源码模式 · 未生成版图', 'Source-Only · No Layout Rendered'),
    description: t(
      '源码与诊断信息已加载到左侧「源码与问题」面板，修复并保存后将自动渲染版图。',
      'Source code and diagnostics are loaded in the Source & Problems panel. Fix and save to render the layout.'
    )
  };
}

export function formatOpenProgress(ev, t) {
  const stage = String(ev?.stage || 'building');
  const stageLabels = {
    checking_cache: t('检查磁盘缓存…', 'Checking disk cache…'),
    hashing: t('计算文件校验…', 'Hashing file…'),
    indexing: t('建立单元索引…', 'Indexing cells…'),
    scanning: t('扫描版图索引…', 'Scanning layout index…'),
    evaluating: t('求值渲染中…', 'Evaluating & rendering…'),
    building: t('构建层次图…', 'Building hierarchy…'),
    writing_cache: t('写入本地缓存…', 'Writing local cache…'),
    drawing: t('正在绘制图层…', 'Drawing layers…'),
    cancelling: t('正在取消…', 'Cancelling…'),
    ready: ev?.cacheHit ? t('命中磁盘缓存 · 就绪', 'Cache hit · Ready') : t('已就绪', 'Ready'),
    cancelled: t('已取消', 'Cancelled')
  };
  const label = stageLabels[stage] || t('正在打开…', 'Opening…');

  let percent = null;
  if (Number.isFinite(ev?.doneBytes) && Number.isFinite(ev?.totalBytes) && ev.totalBytes > 0) {
    percent = Math.max(0, Math.min(100, Math.round((ev.doneBytes / ev.totalBytes) * 100)));
  } else if (Number.isFinite(ev?.doneCells) && Number.isFinite(ev?.totalCells) && ev.totalCells > 0) {
    percent = Math.max(0, Math.min(100, Math.round((ev.doneCells / ev.totalCells) * 100)));
  }

  const parts = [];
  if (Number.isFinite(ev?.totalBytes) && ev.totalBytes > 0) {
    if (Number.isFinite(ev?.doneBytes) && ev.doneBytes > 0 && ev.doneBytes < ev.totalBytes) {
      parts.push(`${formatByteCount(ev.doneBytes)} / ${formatByteCount(ev.totalBytes)}`);
    } else {
      parts.push(formatByteCount(ev.totalBytes));
    }
  }
  if (Number.isFinite(ev?.totalCells) && ev.totalCells > 0) {
    const done = Number.isFinite(ev?.doneCells) ? ev.doneCells.toLocaleString() : '0';
    parts.push(`${done} / ${ev.totalCells.toLocaleString()} ${t('单元', 'cells')}`);
  }

  const indeterminate = ev?.indeterminate !== undefined ? !!ev.indeterminate : percent == null;
  return {
    fileName: ev?.fileName || '',
    stage,
    label,
    percent: indeterminate ? null : percent,
    indeterminate,
    detail: parts.join(' · ')
  };
}
