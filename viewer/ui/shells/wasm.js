import {geomBox,overlap,xbox,latticeRangeWorld,spanBox,worldBox} from '../render/geometry.js';
import {Session,checkReport} from './session.js';
import {d4Child,arefSteps,fitsI64} from '../render/scene.js';

const MAX_WASM_PAGES=256;
const MAX_CONTROL_BYTES=65536;
const ID_D4=[1,0,0,1];
const isIdD4=L=>L[0]===1 && L[1]===0 && L[2]===0 && L[3]===1;
const utf8=new TextEncoder();

export function renderControl(begin,info,bitmap,pages) {
  return {op:'render',begin,content:info.content,work:'1000000000',tile:[256,256],bitmap,pages};
}

export function controlBytes(control) {
  return utf8.encode(JSON.stringify(control)).length;
}

// Plan sealed Wasm render pages with exact composed D4 transforms and BigInt root offsets.
// Enforces the Wasm 256-page manifest cap and 64 KiB serialized control limit, degrading
// cleanly to deduplicated structure-local pages in vector/auto mode while rejecting
// partial, oversized, or non-D4 bitmap coverage.
export function planWasmPages(begin,scene,info,bitmap=false,options={}) {
  // Only clip coverage. Vectors are structure-local and reusable across pans.
  const grid=bitmap && options?.grid, precision=options?.precisionPx??254;
  const scale=grid && grid.s*grid.dpr;
  const area=grid && [grid.cx-(grid.w/2+1)/scale,grid.cy-(grid.h/2+1)/scale,
    grid.cx+(grid.w/2+1)/scale,grid.cy+(grid.h/2+1)/scale];
  const summaries=[];
  const hide=precision===16 || precision===64;
  const threshold=precision===254?8:precision;
  const memo=new Map();
  const bounds=(node,L,x,y)=>{
    if(scene.structs[node]?.hasAbs) return worldBox(scene.structs,node,[L[0],L[2],L[1],L[3],Number(x),Number(y)],memo);
    const b=geomBox(scene.structs[node]);
    return b && xbox([L[0],L[2],L[1],L[3],Number(x),Number(y)],b);
  };
  const roots=scene.displayRoot==null ? info.roots : [scene.displayRoot];
  const nodeInfo=new Map(info.nodes.map(n=>[n.node,n]));
  const layerKey=String(begin.layer);

  const ownOrigins=(s,n)=>s?.virtualFlattens?.length ? undefined : n?.default_provenance;

  const flatPhysicalCache=new Map();
  const flatPhysical=raw=>{
    if (!raw) return null;
    let map=flatPhysicalCache.get(raw.segment);
    if (!map) {
      map=new Map(Object.entries(raw.physical ?? {}).map(([k,arr])=>[Number(k),new Set(arr)]));
      flatPhysicalCache.set(raw.segment,map);
    }
    return map;
  };

  const present=new Map();
  function containsLayer(node) {
    if (present.has(node)) return present.get(node);
    present.set(node,false);
    const s=scene.structs[node];
    if (!s) return false;
    let found=Array.from(s.physical.values()).some(ls=>ls.has(layerKey)) ||
      s.refs.some(r=>containsLayer(r.s));
    if (!found && s.virtualFlattens?.length) {
      const vstack=[s];
      const vseen=new Set();
      while (vstack.length && !found) {
        const cur=vstack.pop();
        for (const vf of cur?.virtualFlattens ?? []) {
          const d=scene.structs[vf.donor];
          if (!d) continue;
          const flatRaw=bitmap && vf.flatSegment ? info.flat_segments?.[vf.flatSegment] : null;
          const phys=flatRaw ? flatPhysical(flatRaw) : d.physical;
          if (Array.from(phys.values()).some(ls=>ls.has(layerKey))) { found=true; break; }
          if (d.virtualFlattens?.length && !vseen.has(vf.donor)) {
            vseen.add(vf.donor);
            vstack.push(d);
          }
        }
      }
    }
    present.set(node,found);
    return found;
  }
  function collectLocal() {
    const pages=[],visited=new Set(),stack=[...roots].reverse();
    let budget=100000;
    while (stack.length) {
      const node=stack.pop();
      if (visited.has(node)) continue;
      if (--budget<0) throw Error('Reduce instance count');
      visited.add(node);
      const s=scene.structs[node],n=nodeInfo.get(node);
      if (!s) continue;
      if (n) {
        const origins=ownOrigins(s,n);
        for (const [page,layers] of s.physical) if (layers.has(layerKey)) {
          if (pages.length>=MAX_WASM_PAGES) throw Error('Reduce instance count');
          const row={node,page,segment_hash:n.segment,page_hash:n.pages[page],offset:['0','0']};
          if (origins) row.origins=origins;
          pages.push(row);
        }
      }
      const vfs=s.virtualFlattens ?? [];
      for (let i=vfs.length-1;i>=0;i--) stack.push(vfs[i].donor);
      for (let i=s.refs.length-1;i>=0;i--) stack.push(s.refs[i].s);
    }
    return pages;
  }

  const pages=[];
  let budget=100000,fallback=null;
  const visitStack=[];
  for (let i=roots.length-1;i>=0;i--) visitStack.push([roots[i],ID_D4,0n,0n]);
  while (visitStack.length && !fallback) {
    const [node,L,px,py]=visitStack.pop();
    if (area) {
      const wb=bounds(node,L,px,py);
      if (wb && !overlap(wb,area)) continue;
    }
    if (--budget<0) { fallback='limit'; break; }
    const s=scene.structs[node],n=nodeInfo.get(node);
    if (!s) continue;
    if (n) {
      const origins=ownOrigins(s,n);
      for (const [page,layers] of s.physical) if (layers.has(layerKey)) {
        const pb=s.pageBounds?.[page];
        if (area && pb && !overlap(xbox([L[0],L[2],L[1],L[3],Number(px),Number(py)],pb),area)) continue;
        if (pages.length>=MAX_WASM_PAGES) { fallback='limit'; break; }
        const row={node,page,segment_hash:n.segment,page_hash:n.pages[page],
          offset:[String(px),String(py)]};
        if (origins) row.origins=origins;
        if (!isIdD4(L)) row.transform=L;
        pages.push(row);
      }
    }
    if (fallback) break;
    // Traverse virtual flatten spans iteratively (no recursion depth cap).
    if (s.virtualFlattens?.length) {
      const vstack=[[s,L,px,py]];
      while (vstack.length && !fallback) {
        const [owner,vL,vpx,vpy]=vstack.pop();
        const vfs=owner?.virtualFlattens;
        if (!vfs?.length) continue;
        const vab=BigInt(vL[0]),vbb=BigInt(vL[1]),vcb=BigInt(vL[2]),vdb=BigInt(vL[3]);
        const nextV=[];
        for (const vf of vfs) {
          if (fallback) break;
          if (--budget<0) { fallback='limit'; break; }
          const d=scene.structs[vf.donor],dn=nodeInfo.get(vf.donor);
          if (!d) continue;
          // vf.m is column-major [m00, m10, m01, m11, tx, ty] -> row-major D4 [m00, m01, m10, m11].
          const e=vf.m[0],f=vf.m[2],g=vf.m[1],h=vf.m[3];
          const childL=[vL[0]*e+vL[1]*g,vL[0]*f+vL[1]*h,vL[2]*e+vL[3]*g,vL[2]*f+vL[3]*h];
          const dx=BigInt(vf.m[4]),dy=BigInt(vf.m[5]);
          const nx=vpx+vab*dx+vbb*dy,ny=vpy+vcb*dx+vdb*dy;
          if (!fitsI64(nx) || !fitsI64(ny)) { fallback='limit'; break; }
          if (area) {
            const db=d.ownBbox ? xbox([childL[0],childL[2],childL[1],childL[3],Number(nx),Number(ny)],d.ownBbox) : bounds(vf.donor,childL,nx,ny);
            if (db && !overlap(db,area)) continue;
          }
          // Vector mode reuses the original donor segment so place(d) and place(d, flatten=True)
          // share one segment/provenance cache and JS filters vf.skipped per occurrence.
          // Bitmap mode uses the pin-stripped flatSegment with origins omitted.
          const flatRaw=bitmap && vf.flatSegment ? info.flat_segments?.[vf.flatSegment] : null;
          const useInfo=flatRaw ?? dn;
          const phys=flatRaw ? flatPhysical(flatRaw) : d.physical;
          const origins=flatRaw ? undefined : ownOrigins(d,dn);
          if (useInfo) for (const [page,layers] of phys) if (layers.has(layerKey)) {
            if (!flatRaw) {
              const pb=d.pageBounds?.[page];
              if (area && pb && !overlap(xbox([childL[0],childL[2],childL[1],childL[3],Number(nx),Number(ny)],pb),area)) continue;
            }
            if (pages.length>=MAX_WASM_PAGES) { fallback='limit'; break; }
            const row={node:vf.donor,page,segment_hash:useInfo.segment,page_hash:useInfo.pages[page],
              offset:[String(nx),String(ny)]};
            if (origins) row.origins=origins;
            if (!isIdD4(childL)) row.transform=childL;
            pages.push(row);
          }
          if (d.virtualFlattens?.length) nextV.push([d,childL,nx,ny]);
        }
        for (let i=nextV.length-1;i>=0;i--) vstack.push(nextV[i]);
      }
    }
    if (fallback) break;
    const ab=BigInt(L[0]),bb=BigInt(L[1]),cb=BigInt(L[2]),db=BigInt(L[3]);
    const nextRefs=[];
    for (const r of s.refs) {
      if (fallback) break;
      const childL=d4Child(L,r);
      const steps=childL ? arefSteps(r) : null;
      if (!childL || !steps) { fallback='nonD4'; break; }
      const {cols,rows,ox,oy,dcx,dcy,drx,dry}=steps;
      let i0=0,j0=0,i1=cols-1,j1=rows-1;
      if (area) {
        const b=bounds(r.s,childL,px+ab*ox+bb*oy,py+cb*ox+db*oy);
        if (b) {
          if (!r.cols && !overlap(b,area)) continue;
          const dc=[Number(ab*dcx+bb*dcy),Number(cb*dcx+db*dcy)];
          const dr=[Number(ab*drx+bb*dry),Number(cb*drx+db*dry)];
          [i0,i1,j0,j1]=latticeRangeWorld({cols,rows,dc,dr},ID_D4,area,b);
          if (i0>i1 || j0>j1) continue;
          const count=(i1-i0+1)*(j1-j0+1);
          const span=Math.max(b[2]-b[0],b[3]-b[1])*scale;
          if (count>MAX_WASM_PAGES || span<=threshold) {
            if (!containsLayer(r.s)) continue;
            const box=spanBox(b,cols,rows,dc,dr);
            const aggregate=Math.max(box[2]-box[0],box[3]-box[1])*scale;
            if (hide && aggregate<=threshold) continue;
            if (count>MAX_WASM_PAGES) summaries.push(box);
            else if (!hide) {
              for(let j=j0;j<=j1;j++) for(let i=i0;i<=i1;i++)
                {
                  const placed=b.map((v,k)=>v+i*dc[k%2]+j*dr[k%2]);
                  if (overlap(placed,area)) summaries.push(placed);
                }
            }
            if (summaries.length>2048) { fallback='limit'; break; }
            continue;
          }
        }
      }
      if ((i1-i0+1)*(j1-j0+1)>budget) { fallback='limit'; break; }
      for (let j=j0;j<=j1;j++) {
        const jb=BigInt(j);
        for (let i=i0;i<=i1;i++) {
          const ib=BigInt(i);
          const dx=ox+dcx*ib+drx*jb, dy=oy+dcy*ib+dry*jb;
          if (!fitsI64(dx) || !fitsI64(dy)) { fallback='limit'; break; }
          const nx=px+ab*dx+bb*dy, ny=py+cb*dx+db*dy;
          if (!fitsI64(nx) || !fitsI64(ny)) { fallback='limit'; break; }
          nextRefs.push([r.s,childL,nx,ny]);
        }
        if (fallback) break;
      }
    }
    for (let i=nextRefs.length-1;i>=0;i--) visitStack.push(nextRefs[i]);
  }

  if (!fallback && controlBytes(renderControl(begin,info,bitmap,pages))>MAX_CONTROL_BYTES) {
    fallback='limit';
  }

  if (fallback==='nonD4') {
    if (bitmap) throw Error('Transformed coverage unavailable');
    const local=collectLocal();
    if (controlBytes(renderControl(begin,info,bitmap,local))>MAX_CONTROL_BYTES)
      throw Error('Reduce instance count');
    return {pages:local,tilesError:'Transformed coverage unavailable'};
  }
  if (fallback==='limit') {
    if (area) {
      // A clipped array can still exceed the serialized control budget.
      // Keep a bounded overview and regenerate at the next viewport.
      return {pages:[],summaries:roots.filter(containsLayer).map(i=>geomBox(scene.structs[i])).filter(Boolean),tilesError:null};
    }
    if (bitmap) throw Error('Reduce instance count');
    const local=collectLocal();
    if (controlBytes(renderControl(begin,info,bitmap,local))>MAX_CONTROL_BYTES)
      throw Error('Reduce instance count');
    return {pages:local,tilesError:'Reduce instance count'};
  }
  return {pages,tilesError:null,...(summaries.length?{summaries}:{})};
}

export const sample=`from __future__ import laylark_0_2

METAL = layer(1, 0)
VIA = layer(2, 0)

class Tech(BaseTech):
    dbu = nm
    grid = nm

@cell(name="Contact", tech=Tech)
def contact():
    for i in range(6):
        place(box((0, 0), (1, 5)), x=i*2, layer=METAL)
        for j in range(3):
            place(box((0, 0), (0.6, 0.6)), x=i*2+0.2, y=j*2+0.2, layer=VIA)

@entry(tech=Tech, dbu=nm, grid=nm)
def main():
    place(contact())
`;

export const isGdsPath = (p) => typeof p === 'string' && /\.(?:gds|gdsii|gds2)$/i.test(p);

export function project(files) {
  const paths=Object.keys(files ?? {});
  const evalConfig=paths.find(p=>/(^|\/)eval-config\.json$/.test(p));
  const entryFile=paths.find(p=>/(^|\/)main\.lyk$/.test(p))??paths.find(p=>p.endsWith('.lyk'));
  if (evalConfig || entryFile) return {cache:true,files,...evalConfig?{evalConfig}:{entryFile}};
  const gdsFile=paths.find(isGdsPath);
  if (gdsFile) return {cache:false,files,gdsFile,readonly:true};
  throw Error('Choose a .lyk, .gds, or workspace file');
}

const ABI_KEYS=new Set([
  'entryFile','entryRoot','entryName','entry','roots','loadOverrides','netlistMap',
  'singleCell','evalConfig','gdsPaths','mode','lenient','resourceLimits',
  'checkTops','checkLevel','cache','steps','files'
]);

export function runtimeProject(input) {
  const out={};
  for (const key of Object.keys(input)) {
    if (ABI_KEYS.has(key) && input[key]!==undefined) out[key]=input[key];
  }
  if (input.envelope) out.cache=false;
  return out;
}

const decode=b=>typeof b==='string'?b:new TextDecoder('utf-8',{fatal:true}).decode(b);

// Build draft permissions before load/record can fail. A nested grant wins
// over a broader primary root. An ambiguous alias stays locked.
export function drafts(input,includeText=true) {
  if (input?.gdsFile && !input.evalConfig && !input.entryFile) return {modules:[],roots:[],entry:-1};
  const {files,evalConfig}=input;
  const text=path=>includeText?decode(files[path]):undefined;
  const paths=Object.keys(files).filter(p=>p.endsWith('.lyk') || p===evalConfig);
  const fallback=()=>paths.map(path=>({path,file:path,root:'workspace',
    readonly:!!evalConfig || !!input.readonly || !!input.envelope,text:text(path)}));
  if (!evalConfig) return {modules:fallback(),roots:[],entry:paths.indexOf(input.entryFile)};
  let config;
  try { config=JSON.parse(decode(files[evalConfig])); } catch { config=null; }
  if (!config?.roots) return {modules:fallback(),roots:[],entry:paths.indexOf(evalConfig)};
  const primary=config.entry_root??config.single_cell?.root;
  const entryFile=config.entry_file??config.single_cell?.file;
  const roots=[];
  for (const [id,grant] of Object.entries(config.roots)) {
    if (typeof grant?.path!=='string') continue;
    const parts=evalConfig.split('/').slice(0,-1);
    for (const part of grant.path.split('/')) {
      if (part==='..') parts.pop();
      else if (part && part!=='.') parts.push(part);
    }
    roots.push({...grant,id,prefix:parts.length?parts.join('/')+'/':''});
  }
  roots.sort((a,b)=>b.prefix.length-a.prefix.length || Number(a.id===primary)-Number(b.id===primary));
  const modules=paths.map(path=>{
    const grant=path===evalConfig?null:roots.find(r=>path.startsWith(r.prefix));
    return {path,file:grant?path.slice(grant.prefix.length):path,root:grant?.id??'config',
      readonly:!grant || grant.id!==primary || !!grant.readonly || !!input.readonly || !!input.envelope ||
        roots.some(r=>r.id!==primary && path.startsWith(r.prefix)),text:text(path)};
  });
  return {modules,roots,entry:modules.findIndex(m=>m.root===primary && m.file===entryFile)};
}

export function guarded(make=()=>new Worker(new URL('./runtime-worker.js',import.meta.url),{type:'module'}),ms=15000) {
  let worker,id=0,ready=false,generation=0,capabilities=null,activeToken=null;
  const cancelled=new Set();
  function reset() {
    worker?.terminate();
    generation++;
    worker=make();
    ready=false;
    capabilities=null;
    activeToken=null;
    cancelled.clear();
  }
  reset();
  function call(method,args,onPatch=null) {
    return new Promise((resolve,reject)=>{
      const ticket=++id;
      const reqToken=method==='renderRgba' ? args?.[0]?.token ?? null : null;
      let timer,patchError=null;
      const finish=()=>{
        clearTimeout(timer);
        if (reqToken!=null && activeToken===reqToken) activeToken=null;
      };
      const fail=e=>{finish();reset();reject(Error(e.message));};
      const arm=()=>{
        clearTimeout(timer);
        timer=setTimeout(()=>fail(Error('Evaluation timed out · worker restarted')),ms);
      };
      if (reqToken!=null) activeToken=reqToken;
      arm();
      worker.onerror=fail;
      worker.onmessage=({data})=>{
        if (!data || data.id!==ticket) return;
        if (Object.prototype.hasOwnProperty.call(data,'patch')) {
          arm();
          if (onPatch && !patchError) {
            try { onPatch(data.patch); }
            catch (e) {
              patchError=e;
              if (reqToken!=null) {
                try { worker.postMessage({cancelRgba:reqToken}); } catch {}
              }
            }
          }
          return;
        }
        finish();
        if (patchError) reject(patchError);
        else if (data.error) reject(Object.assign(Error(data.error.message),data.error));
        else resolve(data.value);
      };
      worker.postMessage({id:ticket,method,args});
    });
  }
  let tail=Promise.resolve();
  const run=(method,args,onPatch=null)=>{
    const result=tail.then(async()=>{
      const reqToken=method==='renderRgba' ? args?.[0]?.token ?? null : null;
      if (reqToken!=null && cancelled.delete(reqToken)) {
        return emptyRgbaSummary({cancelled:true});
      }
      if (!ready) {
        const started=await call('start',[]);
        capabilities=started?.capabilities
          ? {rgbaStream:!!started.capabilities.rgbaStream,viewportTexts:!!started.capabilities.viewportTexts}
          : {rgbaStream:false,viewportTexts:false};
        ready=true;
        if (reqToken!=null && cancelled.delete(reqToken)) {
          return emptyRgbaSummary({cancelled:true});
        }
      }
      return call(method,args,onPatch);
    });
    tail=result.catch(()=>{});
    return result;
  };
  const enqueue=(method,...args)=>run(method,args,null);
  enqueue.stream=(method,args,onPatch)=>run(method,args,onPatch);
  enqueue.cancelRgba=token=>{
    if (token==null) return;
    if (activeToken===token) {
      if (ready && worker) {
        try { worker.postMessage({cancelRgba:token}); } catch {}
      }
      return;
    }
    cancelled.add(token);
    if (cancelled.size>64) cancelled.delete(cancelled.values().next().value);
    if (ready && worker) {
      try { worker.postMessage({cancelRgba:token}); } catch {}
    }
  };
  return Object.defineProperties(enqueue,{
    generation:{get:()=>generation},
    capabilities:{get:()=>capabilities}
  });
}

const emptyRgbaSummary=(overrides={})=>({
  cancelled:false,
  unsupported:false,
  degradedLayers:[],
  activeEngine:'direct',
  maskCacheBytes:0,
  foldedCount:0,
  elapsedMs:0,
  ...overrides
});

export class Wasm extends Session {
  #rgbaStreamOverride=null;
  #rgbaStreamUnavailable=false;
  #cancelledTokens=new Set();

  constructor(call=guarded()) { super(); this.call=call; }
  get recordingId() { return (this.call.generation??1)+'/'+this.stamp?.revision; }
  get supportsRgbaStream() {
    if (this.#rgbaStreamOverride!==null) return this.#rgbaStreamOverride;
    if (this.#rgbaStreamUnavailable) return false;
    if (typeof this.call?.stream!=='function') return false;
    return this.call.capabilities ? !!this.call.capabilities.rgbaStream : true;
  }
  set supportsRgbaStream(value) {
    this.#rgbaStreamOverride=Boolean(value);
  }
  get supportsViewportTexts() {
    if (typeof this.call!=='function') return false;
    if (this.call.capabilities) return !!this.call.capabilities.viewportTexts;
    return this.supportsRgbaStream;
  }
  async #foreground(fn) {
    const resume=this.pauseSurround?.();
    try { return await fn(); }
    finally { resume?.(); }
  }
  cancelRender(token) {
    if (token==null) return;
    this.#cancelledTokens.add(token);
    if (this.#cancelledTokens.size>64) {
      const first=this.#cancelledTokens.values().next().value;
      this.#cancelledTokens.delete(first);
    }
    this.call.cancelRgba?.(token);
  }
  async renderRgba(request,consume) {
    if (request?.token!=null && this.#cancelledTokens.delete(request.token)) {
      return emptyRgbaSummary({cancelled:true});
    }
    if (!this.supportsRgbaStream || typeof this.call?.stream!=='function') {
      return emptyRgbaSummary({unsupported:true});
    }
    const gen=this.call.generation, rev=this.stamp?.revision;
    let attempt=request.attempt ?? 1, error=null;
    const [a,b,c,d]=request.rectRelPx;
    let summary;
    try {
      summary=await this.call.stream('renderRgba',[request],patch=>{
        if (error) return;
        if (this.call.generation!==gen || (rev!=null && this.stamp?.revision!==rev)) {
          this.cancelRender(request.token);
          return;
        }
        try {
          if (!patch || typeof patch!=='object') throw Error('Invalid RGBA patch');
          if ((patch.token!==undefined && patch.token!==request.token) ||
              (patch.generation!==undefined && String(patch.generation)!==String(request.generation)) ||
              (patch.codec!==undefined && patch.codec!==0)) {
            throw Error('Stale RGBA packet');
          }
          if (patch.attempt!==undefined) {
            if (patch.attempt<attempt) return;
            if (patch.attempt>attempt) {
              attempt=patch.attempt;
              consume({kind:'restart'});
            }
          }
          if (patch.kind==='progress') {
            consume(patch);
          } else if (patch.kind==='final' || patch.kind==='preview_flush') {
            if (!Array.isArray(patch.rect) || patch.rect.length!==4) throw Error('Invalid RGBA patch');
            const [x,y,r,t]=patch.rect;
            const raw=patch.data;
            const data=raw instanceof Uint8Array ? raw
              : raw instanceof ArrayBuffer ? new Uint8Array(raw)
              : ArrayBuffer.isView(raw) ? new Uint8Array(raw.buffer,raw.byteOffset,raw.byteLength)
              : null;
            if (!data || x!==a || r!==c || y<b || t>d || t<=y || data.length!==(r-x)*(t-y)*4) {
              throw Error('Invalid RGBA patch');
            }
            consume({...patch,data});
          } else if (!['complete','center_done','cancelled','unsupported'].includes(patch.kind)) {
            throw Error('Invalid RGBA patch');
          }
        } catch (e) {
          error=e;
          this.cancelRender(request.token);
        }
      });
    } catch (e) {
      if (error) throw error;
      if (e?.code==='RGBA_UNSUPPORTED' || e?.code==='UNSUPPORTED') {
        this.#rgbaStreamUnavailable=true;
        return emptyRgbaSummary({unsupported:true});
      }
      throw e;
    }
    if (error) throw error;
    if (this.call.generation!==gen || (rev!=null && this.stamp?.revision!==rev)) {
      return emptyRgbaSummary({cancelled:true});
    }
    return emptyRgbaSummary({
      cancelled:!!summary?.cancelled,
      unsupported:!!summary?.unsupported,
      degradedLayers:Array.isArray(summary?.degradedLayers) ? summary.degradedLayers : [],
      activeEngine:summary?.activeEngine ?? 'direct',
      maskCacheBytes:Number(summary?.maskCacheBytes ?? 0),
      foldedCount:Number(summary?.foldedCount ?? 0),
      elapsedMs:Number(summary?.elapsedMs ?? 0)
    });
  }
  async viewportTexts(request) {
    if (!this.supportsViewportTexts) return {items:[],truncated:false};
    const gen=this.call.generation, rev=this.stamp?.revision;
    return this.#foreground(async()=>{
      try {
        const reply=await this.call('viewportTexts',request);
        if (this.call.generation!==gen || (rev!=null && this.stamp?.revision!==rev)) {
          return {items:[],truncated:false};
        }
        return {
          items:Array.isArray(reply?.items) ? reply.items : [],
          truncated:!!reply?.truncated
        };
      } catch (e) {
        if (e?.code==='UNSUPPORTED' || e?.code==='RGBA_UNSUPPORTED') {
          return {items:[],truncated:false};
        }
        throw e;
      }
    });
  }
  warm() { return this.call('state'); }
  async record(input) {
    this.#cancelledTokens.clear();
    if (input?.gdsFile && !input.evalConfig && !input.entryFile) {
      const raw=input.files?.[input.gdsFile];
      const bytes=raw instanceof Uint8Array ? raw
        : raw instanceof ArrayBuffer ? new Uint8Array(raw)
        : ArrayBuffer.isView(raw) ? new Uint8Array(raw.buffer,raw.byteOffset,raw.byteLength)
        : utf8.encode(String(raw ?? ''));
      const info=await this.call('recordGds',bytes,{name:input.gdsFile});
      this.update(await this.call('state'));
      this.info=info;
      const load={
        modules:[],
        entry:-1,
        entry_name:null,
        readonly_gds:true,
        has_inventory:true,
        gds_bytes:typeof info?.gds_bytes==='number'?info.gds_bytes:bytes.byteLength,
        warnings:[]
      };
      const result={load,status:{generation:this.stamp.revision}};
      for (const k of ['manifest','report','evidence','inventory']) {
        const b=await this.call('artifact',k);
        result[k]=JSON.parse(new TextDecoder().decode(b));
      }
      return result;
    }
    const cleanInput=runtimeProject(input);
    const load=await this.call('load',cleanInput);
    const primary=load.modules[load.entry]?.root;
    const locks=input.evalConfig && new Map(drafts(input,false).modules.map(m=>[m.path,m.readonly]));
    for (const m of load.modules)
      m.readonly=!!m.readonly || !!input.readonly || !!input.envelope || m.root!==primary || (!!locks && locks.get(m.path)!==false);
    let recordInput=cleanInput;
    if (input.evalConfig) {
      try {
        const raw=input.files[input.evalConfig];
        const cfg=JSON.parse(typeof raw==='string'?raw:new TextDecoder().decode(raw));
        if (cfg.single_cell!=null) load.entry_name=null;
        else if (typeof cfg.entry_name==='string') load.entry_name=cfg.entry_name;
      } catch {}
    } else {
      const entries=(load.modules[load.entry]?.exports??[]).filter(e=>e.kind==='entry').map(e=>e.name);
      const chosen=input.entryName ?? (entries.length>1 ? (entries.includes('main')?'main':entries[0]) : entries[0]);
      if (chosen) {
        load.entry_name=chosen;
        if (!input.entryName && entries.length>1) recordInput={...cleanInput,entryName:chosen};
      }
    }
    const info=await this.call('record',recordInput);
    this.update(await this.call('state'));
    this.info=info;
    const result={load,status:{generation:this.stamp.revision}};
    for (const k of ['manifest','report','evidence','inventory']) {
      const b=await this.call('artifact',k);
      result[k]=JSON.parse(new TextDecoder().decode(b));
    }
    return result;
  }
  gds() { return this.#foreground(()=>this.call('artifact','gds')); }
  async check(root,level) {
    return this.#foreground(async()=>{
      const bytes=root ? await this.call('checkWith',root,level) :
        level===undefined ? await this.call('check') : await this.call('checkAll',level);
      return checkReport(new TextDecoder().decode(bytes));
    });
  }
  async control(c) { return this.#foreground(async()=>(await this.call('request',c)).control); }
  async view(v) { return this.#foreground(async()=>{ await this.control(v); this.update(await this.call('state')); }); }
  replay(i) { return this.#foreground(()=>this.call('replayInterval',i)); }
  async display(layer,box,scene,bitmap=this.bitmap,opts={}) {
    if (!bitmap || !opts?.grid) return super.display(layer,box,scene,bitmap,opts);
    const options={...opts};
    const result=await super.display(layer,box,scene,bitmap,options);
    if (!options.summaries?.length) return result;
    const {w,h,cx,cy,s,dpr}=opts.grid, step=opts.step??1;
    const project=(x,c,n)=>Math.max(0,Math.min(Math.ceil(n/step),Math.round(((x-c)*s*dpr+n/2)/step)));
    const blocks=result.blocks.slice();
    for (const [a,b,c,d] of options.summaries) {
      if (c<cx-w/(2*s*dpr) || d<cy-h/(2*s*dpr)) continue;
      const x=project(a,cx,w), y=project(b,cy,h);
      if(x*step>=w || y*step>=h) continue;
      const width=Math.max(1,project(c,cx,w)-x),height=Math.max(1,project(d,cy,h)-y);
      const add=(kind,i,j,w,h)=>blocks.push({family:1,kind,x:i*step,y:j*step,w,h,step,encoding:0,data:new Uint8Array()});
      add(0,x,y,width,height);
      add(1,x,y,1,height); add(2,x+width-1,y,1,height);
      add(3,x,y,width,1); add(4,x,y+height-1,width,1);
    }
    return {...result,blocks,simplified:true};
  }
  async render(begin,scene,bitmap=this.bitmap??false,opts=null) {
    const info=this.info;
    const {pages,tilesError,summaries}=planWasmPages(begin,scene,info,bitmap,opts);
    if (opts) opts.summaries=summaries;
    // Artifact calls are forbidden while the engine is waiting on a feed.
    const nodeSeg=new Map((info.nodes??[]).map(n=>[n.node,n.segment]));
    const blobs=new Map();
    for (const p of pages) {
      const customSeg=p.segment_hash!==nodeSeg.get(p.node) ? p.segment_hash : undefined;
      for (const [kind,hash] of [['segment',p.segment_hash],['origins',p.origins],['page',p.page_hash]]) {
        if (hash && !blobs.has(hash)) {
          const args=kind==='page' ? [p.node,p.page,...customSeg?[customSeg]:[]]
            : kind==='segment' && customSeg ? [p.node,undefined,customSeg]
            : [p.node];
          blobs.set(hash,await this.call('artifact',kind,...args));
        }
      }
    }
    let msg=await this.call('request',renderControl(begin,info,bitmap,pages));
    const out=[];
    for (let i=0;i<100000;i++) {
      const c=msg.control;
      if (c.op==='need') {
        const b=blobs.get(c.hash);
        if (!b) throw Error('Missing display artifact');
        msg=await this.call('feed',c.ticket,b);
      } else {
        if (c.error) return c;
        if (c.op!=='pending') out.push(msg);
        if (c.op==='tx_commit') {
          if (tilesError && out.some(m=>m.control.op==='tx_begin' && m.control.target==='tiles'))
            throw Error(tilesError);
          return out;
        }
        msg=await this.call('poll');
      }
    }
    throw Error('Display pending');
  }
}
