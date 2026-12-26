import {layerGroups} from './tiles.js';

const neighbors = [[0,-1],[0,1],[-1,0],[1,0],[-1,-1],[1,-1],[-1,1],[1,1]];

export function outerRegions(grid) {
  const [x,y,right,top] = grid.center;
  const xs = [0,x,right,grid.w], ys = [0,y,top,grid.h];
  return neighbors.map(([rx,ry]) => ({
    key:String([rx,ry]), rect:[xs[rx+1],ys[ry+1],xs[rx+2],ys[ry+2]]
  })).filter(({rect:[a,b,c,d]}) => c>a && d>b);
}

const settledStatuses = new Set(['ready','ready-empty','preview','reduced']);

export function centerRegion(scene) {
  const {w,h,center} = scene.tileView;
  const settled = new Set();
  scene.slots.forEach(({status},li) => {
    if (settledStatuses.has(status)) settled.add(li);
  });
  const rect = scene.unified ? [0,0,w,h] : center ?? [0,0,w,h];
  return {rect, layerBlocks:scene.tileLayers, settled, coarse:scene.coarse};
}

export function renderedRects(scene, shown, fineOnly = false) {
  if (fineOnly && scene.coarse) return [];
  if (!scene.regions) return scene.renderedRects ?? null;
  if (scene.unified) {
    if (fineOnly && scene.slots.some((slot,li)=>shown(li) && !settledStatuses.has(slot.status))) return [];
    const limited = scene.slots.filter((slot,li)=>shown(li) && slot.set?.areas);
    if (limited.length) {
      const others = limited.slice(1).map(slot=>new Set(slot.set.areas.map(String)));
      return limited[0].set.areas.filter(rect=>others.every(set=>set.has(String(rect))));
    }
  }
  const rects = [];
  for (const region of scene.regions.values()) {
    if (fineOnly && region.coarse) continue;
    if (scene.layers.every((_,li) => !shown(li) || region.settled.has(li))) rects.push(region.rect);
  }
  return rects;
}

// A logical surround may still be completely empty beyond the center.
export function overlapsResident(scene, live) {
  const g = scene.tileView, k = g.s*g.dpr;
  const x = g.w/2+(live.cx-g.cx)*k, y = g.h/2+(live.cy-g.cy)*k;
  const w = live.width*k/(2*live.s), h = live.height*k/(2*live.s);
  const regions = scene.regions?.values() ?? [{rect:[0,0,g.w,g.h]}];
  for (const {rect:[a,b,c,d]} of regions)
    if (x+w>a && y+h>b && x-w<c && y-h<d) return true;
  return false;
}

// The abutting grid cells have disjoint interiors. Compare the sum of their
// intersections with the requested viewport, including the style halo.
export function coversViewport(scene, live, halo, shown) {
  const g = scene.tileView;
  if (!g || scene.coarse || live.s !== g.s || live.dpr !== g.dpr) return false;
  const k = g.s*g.dpr;
  const x = g.w/2+(live.cx-g.cx)*k, y = g.h/2+(live.cy-g.cy)*k;
  const w = Math.round(live.width*g.dpr)/2+halo, h = Math.round(live.height*g.dpr)/2+halo;
  let area = 0;
  for (const [a,b,c,d] of renderedRects(scene,shown,true) ?? []) {
    area += Math.max(0,Math.min(c,x+w)-Math.max(a,x-w))*Math.max(0,Math.min(d,y+h)-Math.max(b,y-h));
  }
  return area >= 4*w*h-1e-6;
}

function cost(layerBlocks, pool) {
  let bytes = 0, gpu = 0;
  for (const blocks of layerBlocks) if (blocks) {
    for (const block of blocks) bytes += 56 + (block.data?.buffer.byteLength ?? 0);
    if (pool) for (const c of pool.chunks(blocks)) gpu += c.bytes;
  }
  return {bytes,gpu};
}

// Independent of the foreground presentation lifecycle. The owner cancels
// before changing the viewport, layer visibility or the active recording.
export function createIdleJob({session, renderer, nextToken, eligible, shown, outerLimit = 256*1024*1024}) {
  let timer, job;
  function cancel() {
    clearTimeout(timer);
    if (!job) return;
    const {renderToken} = job;
    job = null;
    session.cancelRender(renderToken);
    renderer.pool?.cancel(renderToken);
  }
  async function expand(scene) {
    const {pool} = renderer;
    const center = scene.regions.get('0,0');
    let retained = 0, forecast = cost(center.layerBlocks,null);
    for (const r of scene.regions.values()) if (r !== center) {
      retained += r.bytes;
      forecast = r;
    }
    const active = scene.layers.map((_,li)=>li).filter(shown);
    if (!active.every(li => settledStatuses.has(scene.slots[li].status))) return;
    const fetch = active.filter(li=>!scene.completeVectors.has(li));
    if (!fetch.length) return;
    const regions = outerRegions(scene.tileView);
    for (const coarse of [true,false]) for (const {key,rect} of regions) {
      // Match valid_step on the server, including legacy unaligned grids.
      if (coarse && ((rect[2]-rect[0])%4 || (rect[3]-rect[1])%4)) continue;
      const previous = scene.regions.get(key);
      if (previous && (coarse || !previous.coarse) && active.every(li=>previous.settled.has(li))) continue;
      const otherBytes = retained - (previous?.bytes ?? 0);
      if (!eligible(scene) || otherBytes+forecast.bytes>outerLimit) return;
      const renderToken = nextToken();
      const task = job = {renderToken};
      const current = () => job === task && eligible(scene);
      const jobs = fetch.map(li => ({layerIndex:li,layer:scene.layers[li].ld,
        bitmap:true,previewStep:coarse ? 4 : null,coveredBox:rect.map(String)}));
      const layerBlocks = [];
      try {
        const result = await session.renderLayersParallel(jobs,{renderToken,current,onLayer(ev) {
          if (!current()) return;
          if (ev.status === 'reduce') layerBlocks[ev.layerIndex] = [];
          else if (ev.status === 'ready' && ev.set.begin.target === 'tiles')
            layerBlocks[ev.layerIndex] = ev.set.blocks;
        }});
        if (!current() || result.cancelled || !fetch.every(li=>layerBlocks[li])) return;
        const {bytes,gpu} = cost(layerBlocks,pool);
        if (otherBytes+bytes>outerLimit) return;
        // Compact blocks remain resident even if textures must stream on demand.
        if (pool && !pool.streamed && pool.bytes+gpu<=pool.limit*0.75 &&
            !layerBlocks.every(blocks=>pool.stage({begin:{target:'tiles'},blocks},renderToken))) {
          pool.cancel(renderToken);
        }
        const region = {rect,coarse,layerBlocks,settled:new Set(active),bytes,gpu};
        scene.regions.set(key,region);
        pool?.commit(layerGroups(scene).flat());
        retained = otherBytes+bytes;
        forecast = region;
        renderer.cache = null;
      } finally {
        if (job === task) {
          job = null;
          pool?.cancel(renderToken);
        }
      }
    }
  }
  function schedule(scene) {
    cancel();
    if (!scene?.regions || !scene.tileView.center) return;
    timer = setTimeout(() => {
      if (eligible(scene)) expand(scene).catch(() => {}); // Speculative work must not fail the foreground.
    },375);
  }
  return {schedule,cancel};
}
