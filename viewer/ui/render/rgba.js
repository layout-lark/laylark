// Device rectangles are half-open, y-up and relative to one immutable DBU anchor.
import {viewport} from '../shells/session.js';
import {cssColor, rgba} from './palette.js';
import {passColors} from '../styles/draw.js';
import {effectiveObjectFilter, wireObjectFilter} from './display-filter.js';

export const surfaceBudget = 192 * 1024 * 1024;
export const webSurfaceBudget = 48 * 1024 * 1024;
export const maxSurfaceSide = 8192;
export const webMaxSurfaceSide = 4096;
const mod = (n,d) => ((n%d)+d)%d;
const nonempty = ([x,y,r,t]) => r>x && t>y;
export const intersect = ([x,y,r,t],[a,b,c,d]) => [Math.max(x,a),Math.max(y,b),Math.min(r,c),Math.min(t,d)];
export function subtract(rect, cover) {
  const [x,y,r,t] = rect, [a,b,c,d] = intersect(rect,cover);
  if (a>=c || b>=d) return [rect];
  return [[x,y,r,b],[x,d,r,t],[x,b,a,d],[c,b,r,d]].filter(nonempty);
}

export function dimensions(view, maxTexture, budget = surfaceBudget, maxSide = maxSurfaceSide) {
  const W = Math.max(1,Math.round(view.width*view.dpr)), H = Math.max(1,Math.round(view.height*view.dpr));
  const m = Math.min(maxSide,maxTexture);
  const r = Math.min(3,m/W,m/H,Math.sqrt(budget/(4*W*H)));
  const w = Math.max(1,Math.floor(W*r)), h = Math.max(1,Math.floor(H*r));
  return {w,h,cw:Math.min(w,W),ch:Math.min(h,H),scale:Math.min(1,r)};
}

// Exact missing rectangles retain partial edge blocks. Rebuild the compact
// completion index after a move, including arbitrary non-block-aligned pans.
export class Completion {
  constructor(rect) {
    this.rect = rect;
    this.cols = Math.ceil((rect[2]-rect[0])/64);
    this.rows = Math.ceil((rect[3]-rect[1])/64);
    this.bits = new Uint8Array(Math.ceil(this.cols*this.rows/8));
    this.reset();
  }
  reset() { this.holes = [this.rect]; this.bits.fill(0); }
  index() {
    // Merge adjacent strips before planning the next RPC. Out-of-order band
    // completion must not turn four surround rectangles into one per row.
    for (const axis of [1,0]) {
      const other=1-axis, merged=[];
      this.holes.sort((a,b)=>a[other]-b[other] || a[other+2]-b[other+2] || a[axis]-b[axis]);
      for (const rect of this.holes) {
        const prev=merged.at(-1);
        if (prev && prev[other]===rect[other] && prev[other+2]===rect[other+2] && prev[axis+2]===rect[axis])
          prev[axis+2]=rect[axis+2];
        else merged.push(rect.slice());
      }
      this.holes=merged;
    }
    this.bits.fill(255);
    const [x,y] = this.rect;
    for (const [a,b,c,d] of this.holes) {
      for (let j=(b-y)>>6;j*64<d-y;j++) for (let i=(a-x)>>6;i*64<c-x;i++) {
        const n = j*this.cols+i;
        this.bits[n>>3] &= ~(1<<(n&7));
      }
    }
  }
  move(next) {
    this.holes = this.missing(intersect(next,this.rect)).concat(subtract(next,this.rect));
    this.rect = next;
    this.index();
  }
  invalidate(area) {
    this.holes=this.holes.flatMap(rect=>subtract(rect,area)).concat([area]);
    this.index();
  }
  finish(area) {
    this.holes = this.holes.flatMap(rect=>subtract(rect,area));
    this.index();
  }
  missing(area=this.rect) {
    if (!nonempty(area)) return [];
    const [x,y] = this.rect, [a,b,c,d] = area;
    for (let j=(b-y)>>6;j*64<d-y;j++) for (let i=(a-x)>>6;i*64<c-x;i++) {
      const n = j*this.cols+i;
      if (!(this.bits[n>>3] & (1<<(n&7)))) return this.holes.map(rect=>intersect(rect,area)).filter(nonempty);
    }
    return [];
  }
}

// Physical rectangles plus source offsets for UNPACK_ROW_LENGTH.
export function splitRing({bounds:[x,y],ring:[rx,ry],w,h},[a,b,c,d]) {
  const parts = (i,len,n) => [[i,Math.min(len,n-i),0],[0,len-(n-i),n-i]].filter(p=>p[1]>0);
  const out = [];
  for (const [tx,width,sx] of parts(mod(a-x+rx,w),c-a,w))
    for (const [ty,height,sy] of parts(mod(b-y+ry,h),d-b,h))
      out.push([tx,ty,width,height,sy*(c-a)+sx]);
  return out;
}

function roundRatio(n,d) {
  const q = n/d, r = n%d;
  return q + (2n*r > d ? 1n : 2n*r <= -d ? -1n : 0n);
}
export class Surface {
  constructor(view,maxTexture,key,budget,maxSide=maxSurfaceSide) {
    Object.assign(this,dimensions(view,maxTexture,budget,maxSide));
    this.key = key;
    this.s = view.s;
    this.dpr = view.dpr;
    this.anchorDbu = [view.cx,view.cy].map(n=>Math.round(n/2)*2);
    const {num,den} = viewport(1,1,0,0,1/(view.s*view.dpr*this.scale)).grid.dbu_per_pixel;
    this.dbuPerPx = [Number(num),den];
    this.anchorWorldPx = this.anchorDbu.map(n=>String(roundRatio(BigInt(n)*BigInt(den),BigInt(num))));
    this.ring = [0,0];
    this.move(view);
  }
  relative(v) {
    const [n,d] = this.dbuPerPx;
    return [v.cx,v.cy].map((c,i)=>(c-this.anchorDbu[i])*d/n);
  }
  move(v) {
    const [cx,cy] = this.relative(v), {w,h,cw,ch} = this;
    const a = -Math.round(cw/2-cx), b = -Math.round(ch/2-cy);
    const x = a-Math.floor((w-cw)/2), y = b-Math.floor((h-ch)/2);
    this.center = [a,b,a+cw,b+ch];
    const next = [x,y,x+w,y+h], old = this.bounds;
    this.bounds = next;
    if (!old) { this.done = new Completion(next); return [[0,0,w,h]]; }
    const dx=x-old[0],dy=y-old[1];
    this.ring = [mod(this.ring[0]+dx,w),mod(this.ring[1]+dy,h)];
    this.done.move(next);
    if (Math.abs(dx)>=w || Math.abs(dy)>=h) return [[0,0,w,h]];
    // Two full-axis strips. Overlap at the corner is harmless.
    const out = [], [rx,ry]=this.ring;
    const strip = (start,n,limit,emit) => {
      if (!n) return;
      start=mod(start,limit);
      emit(start,Math.min(limit-start,n));
      if (start+n>limit) emit(0,start+n-limit);
    };
    strip(rx-Math.max(0,dx),Math.abs(dx),w,(i,n)=>out.push([i,0,n,h]));
    strip(ry-Math.max(0,dy),Math.abs(dy),h,(i,n)=>out.push([0,i,w,n]));
    return out;
  }
  request() {
    const {dbuPerPx,anchorDbu,anchorWorldPx,dpr} = this;
    return {dbuPerPx,anchorDbu,anchorWorldPx,ks:Math.max(1,Math.round(dpr))};
  }
}

function cssRgbAlpha(varName, fallbackRgb, fallbackAlpha = 1) {
  if (typeof document === 'undefined') return { rgb: fallbackRgb, alpha: fallbackAlpha };
  const raw = cssColor(varName, '');
  if (!raw) return { rgb: fallbackRgb, alpha: fallbackAlpha };
  const m = raw.match(/rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)/i);
  if (m) {
    const alpha = m[4] == null ? 1 : m[4].endsWith('%') ? parseFloat(m[4]) / 100 : parseFloat(m[4]);
    return {
      rgb: [Math.round(Number(m[1])), Math.round(Number(m[2])), Math.round(Number(m[3]))],
      alpha: Number.isFinite(alpha) ? Math.max(0, Math.min(1, alpha)) : fallbackAlpha
    };
  }
  const hex = raw.trim().match(/^#([0-9a-f]{6})$/i);
  if (hex) {
    const n = parseInt(hex[1], 16);
    return { rgb: [(n >> 16) & 255, (n >> 8) & 255, n & 255], alpha: fallbackAlpha };
  }
  const [r, g, b] = rgba(raw, 1);
  return { rgb: [Math.round(r * 255), Math.round(g * 255), Math.round(b * 255)], alpha: fallbackAlpha };
}

export function snapshot(scene,res,visible,styleRevision,tick,background,objectFilter=null,maxDepth=null,opts=null) {
  const rgb = c => c == null ? null : [c>>16&255,c>>8&255,c&255];
  const bg = background ?? rgba(cssColor('--canvas','#f7f8fb'),1).slice(0,3).map(x=>Math.round(x*255));
  const f = effectiveObjectFilter(scene,objectFilter);
  const allowShapes = f.shapes || f.pins;
  const allowText = f.text && opts?.drawTextOrigins !== false;
  const passes = [];
  const visibleLayerIndices = new Set();
  for (const p of res.passes) {
    if (!visible[p.entry] || res.entries?.[p.entry]?.disabled) continue;
    for (const li of p.layers) visibleLayerIndices.add(li);
    const c = passColors(p,tick,(bg[0]<<16)|(bg[1]<<8)|bg[2]);
    const pass = {layers:p.layers.map(li=>scene.layers[li].ld),width:Math.max(1,p.width ?? 1),opacity:p.opacity ?? 1,
      fill:p.shapes && allowShapes ? rgb(c.fill) : null,frame:p.shapes && allowShapes ? rgb(c.frame) : null,
      cross:p.shapes && allowShapes ? rgb(c.cross) : null,
      text:p.texts && allowText && p.text.visible!==false ? rgb(c.text) : null,pattern:res.patterns[p.pattern]?.rows ?? [],
      dash:res.lines[p.line] ?? '',dashScale:p.dashScale!==false};
    if (pass.fill || pass.frame || pass.cross || pass.text) passes.push(pass);
  }
  if (res.layers) {
    for (let li = 0; li < res.layers.length; li++) {
      if (res.layers[li]?.entries?.some(ei => !res.entries?.[ei]?.disabled && visible[ei])) visibleLayerIndices.add(li);
    }
  }
  const out = {styleRevision,background:bg,passes};
  if (objectFilter) {
    out.objectFilter = wireObjectFilter(f);
  }
  if ((maxDepth != null || f.cells === 'frame' || f.externalGds === 'frame') && visibleLayerIndices.size) {
    const visibleLayers = [];
    const seenLd = new Set();
    for (const li of visibleLayerIndices) {
      const ld = scene.layers[li]?.ld;
      if (!ld) continue;
      const k = ld[0] + '/' + ld[1];
      if (seenLd.has(k)) continue;
      seenLd.add(k);
      visibleLayers.push(ld);
    }
    if (visibleLayers.length) {
      const cellStroke = cssRgbAlpha('--frame-box', [8, 121, 98], 1);
      const cellFill = cssRgbAlpha('--frame-fill', [8, 121, 98], 0.08);
      const extStroke = cssRgbAlpha('--frame-ext-box', [180, 83, 9], 1);
      const extFill = cssRgbAlpha('--frame-ext-fill', [180, 83, 9], 0.08);
      out.cellFrames = {
        cellStroke: cellStroke.rgb,
        cellFill: cellFill.alpha > 0 ? cellFill.rgb : null,
        cellFillOpacity: cellFill.alpha,
        extStroke: extStroke.rgb,
        extFill: extFill.alpha > 0 ? extFill.rgb : null,
        extFillOpacity: extFill.alpha,
        dash: [],
        visibleLayers
      };
    }
  }
  return out;
}

// Foreground queries run outside the surround stream. Multiple overlapping
// queries share one pause, and an old job can never resume into a newer view.
export function nextSurround(surface) {
  if (!surface.center) return surface.done.missing()[0];
  const [x,y,r,t]=surface.center, [a,b,c,d]=surface.bounds;
  for (const area of [[x,t,r,d],[x,b,r,y],[a,y,x,t],[r,y,c,t],
    [a,t,x,d],[r,t,c,d],[a,b,x,y],[r,b,c,y]]) {
    const hole=surface.done.missing(area)[0];
    if (hole) return hole;
  }
}

export function cacheSurround(session,surface,request,nextToken,upload,onError) {
  let disposed=false, paused=0, running=false, token=null, interrupted=false, timer;
  const schedule = () => {
    clearTimeout(timer);
    if (!disposed && !paused && !running) timer=setTimeout(run,0);
  };
  const pause = () => {
    paused++;
    if (token!==null && !interrupted) {
      interrupted=true;
      session.cancelRender(token);
    }
    return () => { paused--; schedule(); };
  };
  const run = async () => {
    if (disposed || paused || running) return;
    running=true;
    try {
      while (!disposed && !paused) {
        const rect = nextSurround(surface);
        if (!rect) break;
        token=nextToken();
        interrupted=false;
        const summary=await session.renderRgba({...request,stage:'surround',token,rectRelPx:rect},patch=>{
          if (disposed || interrupted) return;
          if (patch.kind==='restart') { surface.done.invalidate(rect); return; }
          upload(patch);
          if (patch.kind==='final') surface.done.finish(patch.rect);
        });
        token=null;
        if (disposed) return;
        if (summary.unsupported || summary.degradedLayers?.length) {
          surface.done.invalidate(rect);
          if (!interrupted) return;
          break;
        }
        if (interrupted) break;
        if (summary.cancelled || surface.done.missing(rect).length) {
          surface.done.invalidate(rect);
          return;
        }
      }
    } catch (e) { if (!disposed && !interrupted) onError(e); }
    finally {
      running=false;
      token=null;
      if (interrupted && !disposed) schedule();
    }
  };
  session.pauseSurround=pause;
  schedule();
  return () => {
    disposed=true;
    clearTimeout(timer);
    if (session.pauseSurround===pause) session.pauseSurround=null;
    if (token!==null) session.cancelRender(token);
  };
}
