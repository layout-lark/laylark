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
  const evalConfig=paths.find(p=>/(^|\/)eval-config\.json$/i.test(p));
  const entryFile=paths.find(p=>/(^|\/)main\.lyk$/i.test(p))??paths.find(p=>/\.lyk$/i.test(p));
  if (evalConfig || entryFile) return {cache:true,files,...evalConfig?{evalConfig}:{entryFile}};
  const gdsFile=paths.find(isGdsPath);
  if (gdsFile) return {cache:false,files,gdsFile,readonly:true};
  throw Error('Choose a .lyk, .gds, or workspace file');
}

const ABI_KEYS=new Set([
  'entryFile','entryRoot','entryName','entry','roots','loadOverrides','netlistMap',
  'singleCell','evalConfig','gdsPaths','mode','lenient','resourceLimits',
  'checkTops','checkLevel','cache','steps','files','allowMissingNetlists'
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

export function validMountSlot(slot) {
  return typeof slot==='string' && slot.length>0 && slot!=='workspace' &&
    !slot.startsWith('-') && /^[A-Za-z0-9_-]+$/.test(slot);
}

export function extractLoadRefs(text) {
  if (typeof text!=='string') return [];
  const out=[], seen=new Set();
  for (const rawLine of text.split(/\r?\n/)) {
    const trimmed=rawLine.trimStart();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const re=/(?:^|[^A-Za-z0-9_])load\(\s*(['"])@([A-Za-z0-9_-]+)\/([^'"]*)\1/g;
    let m;
    while ((m=re.exec(trimmed))!==null) {
      const slot=m[2], rel=m[3] ?? '';
      const sig=slot+'/'+rel;
      if (validMountSlot(slot) && !seen.has(sig)) {
        seen.add(sig);
        out.push({slot,rel});
      }
    }
  }
  return out;
}

export function extractLoadSlots(text) {
  const out=[], seen=new Set();
  for (const {slot} of extractLoadRefs(text)) {
    if (!seen.has(slot)) {
      seen.add(slot);
      out.push(slot);
    }
  }
  return out;
}

function parseEvalConfigOf(input) {
  if (input?.evalConfig && input.files?.[input.evalConfig]) {
    try { return JSON.parse(decode(input.files[input.evalConfig])); } catch {}
  }
  return null;
}

function allocVirtualPrefix(base, takenLower) {
  for (let i = 0; ; i++) {
    const cand = `${base}_${i}`;
    const low = cand.toLowerCase();
    if (!takenLower.has(low)) {
      takenLower.add(low);
      return cand;
    }
  }
}

function getSealedBaseline(input) {
  if (input?._sealedBaseline) return input._sealedBaseline;
  const manifestMounts = new Map();
  const manifestNetlists = new Set();
  const manifestRoots = new Set();
  const sealedDirs = new Set();
  const sealedTopLower = new Set();
  const takenLower = new Set();
  const cfg = parseEvalConfigOf(input);
  if (cfg?.roots && typeof cfg.roots === 'object') {
    for (const [id, row] of Object.entries(cfg.roots)) {
      manifestRoots.add(id);
      if (row?.mounts && typeof row.mounts === 'object') {
        const set = new Set(Object.keys(row.mounts));
        if (set.size) manifestMounts.set(id, set);
      }
    }
  } else if (input?.roots && typeof input.roots === 'object') {
    for (const id of Object.keys(input.roots)) manifestRoots.add(id);
  }
  const entryRoot = cfg?.single_cell?.root ?? cfg?.entry_root ?? input?.entryRoot ?? 'workspace';
  manifestRoots.add(entryRoot);
  if (cfg?.netlist_map && typeof cfg.netlist_map === 'object') {
    for (const k of Object.keys(cfg.netlist_map)) manifestNetlists.add(k);
  }
  const manifestGdsSearchPaths = Array.isArray(cfg?.gds_search_paths)
    ? cfg.gds_search_paths.map(String)
    : Array.isArray(input?.gdsPaths)
      ? input.gdsPaths.map(String)
      : [];
  for (const k of Object.keys(input?.files ?? {})) {
    const slash = k.indexOf('/');
    const top = slash > 0 ? k.slice(0, slash) : k;
    if (top) {
      takenLower.add(top.toLowerCase());
      if (input?.envelope) {
        if (slash > 0) sealedDirs.add(top);
        sealedTopLower.add(top.toLowerCase());
      }
    }
  }
  const mountPrefix = allocVirtualPrefix('__viewer_mounts', takenLower);
  const netlistPrefix = allocVirtualPrefix('__viewer_netlists', takenLower);
  const gdsPrefix = allocVirtualPrefix('__viewer_gds', takenLower);
  return {
    manifestMounts,
    manifestNetlists,
    manifestRoots,
    manifestGdsSearchPaths,
    sealedDirs,
    sealedTopLower,
    mountPrefix,
    netlistPrefix,
    gdsPrefix
  };
}

function getOwnedFiles(input) {
  return new Set(input?._sessionOwnedFiles instanceof Set ? input._sessionOwnedFiles : []);
}

function normalizeRelParts(rel) {
  if (typeof rel !== 'string' || !rel || rel.includes('\\') || rel.startsWith('/')) return null;
  const parts = [];
  for (const seg of rel.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..' || seg.toLowerCase() === '.git' || seg.includes(':')) return null;
    parts.push(seg);
  }
  return parts;
}

function resolveWebEntryRootPrefix(input) {
  const cfg = parseEvalConfigOf(input);
  if (cfg?.roots && typeof cfg.roots === 'object') {
    const entryRoot = cfg.single_cell?.root ?? cfg.entry_root;
    const rawPath = cfg.roots?.[entryRoot]?.path;
    if (typeof rawPath === 'string') {
      const parts = input?.evalConfig ? input.evalConfig.split('/').slice(0, -1) : [];
      for (const seg of rawPath.split('/')) {
        if (seg === '..') parts.pop();
        else if (seg && seg !== '.') parts.push(seg);
      }
      return parts.length ? parts.join('/') + '/' : '';
    }
  }
  if (input?.roots && typeof input.roots === 'object') {
    const entryRoot = input.entryRoot ?? 'workspace';
    const rawPath = input.roots?.[entryRoot]?.path;
    if (typeof rawPath === 'string') {
      const parts = [];
      for (const seg of rawPath.split('/')) {
        if (seg === '..') parts.pop();
        else if (seg && seg !== '.') parts.push(seg);
      }
      return parts.length ? parts.join('/') + '/' : '';
    }
  }
  return '';
}

function joinWebRootAndRel(rootPrefix, subRoot, declaredPath) {
  const fileParts = normalizeRelParts(declaredPath);
  if (!fileParts || !fileParts.length) return null;
  let subParts = [];
  if (subRoot) {
    subParts = normalizeRelParts(subRoot);
    if (!subParts) return null;
  }
  const baseParts = rootPrefix ? rootPrefix.replace(/\/+$/, '').split('/').filter(Boolean) : [];
  return [...baseParts, ...subParts, ...fileParts].join('/');
}

function findLocalWebNetlist(input, decl) {
  if (!input || !decl?.default_path) return null;
  const files = input.files ?? {};
  const rootPrefix = resolveWebEntryRootPrefix(input);
  const searchRoots = Array.isArray(decl.roots) && decl.roots.length ? decl.roots : [''];
  for (const r of searchRoots) {
    const candidate = joinWebRootAndRel(rootPrefix, r, decl.default_path);
    if (candidate && Object.hasOwn(files, candidate)) return candidate;
  }
  return null;
}

function pruneOrphanedWebMounts(rootsObj, entryRoot, baseline, nextFiles, nextOwned, nextUserMounts, relPrefix) {
  const reachable = new Set();
  const stack = [];
  if (rootsObj[entryRoot]) {
    reachable.add(entryRoot);
    stack.push(entryRoot);
  }
  for (const mId of baseline.manifestRoots) {
    if (rootsObj[mId] && !reachable.has(mId)) {
      reachable.add(mId);
      stack.push(mId);
    }
  }
  while (stack.length) {
    const cur = stack.pop();
    const mounts = rootsObj[cur]?.mounts;
    if (mounts && typeof mounts === 'object') {
      for (const target of Object.values(mounts)) {
        if (typeof target === 'string' && rootsObj[target] && !reachable.has(target)) {
          reachable.add(target);
          stack.push(target);
        }
      }
    }
  }
  const removedRoots = new Set();
  const mountNeedle = `${baseline.mountPrefix}/`;
  for (const [id, row] of Object.entries(rootsObj)) {
    if (reachable.has(id) || baseline.manifestRoots.has(id)) continue;
    const p = typeof row?.path === 'string' ? row.path : '';
    const idx = p.indexOf(mountNeedle);
    if (idx < 0) continue;
    const virtualDir = p.slice(idx);
    const virtualPrefix = virtualDir.endsWith('/') ? virtualDir : virtualDir + '/';
    delete rootsObj[id];
    removedRoots.add(id);
    for (const k of Object.keys(nextFiles)) {
      if (k.startsWith(virtualPrefix) && nextOwned.has(k)) {
        delete nextFiles[k];
        nextOwned.delete(k);
      }
    }
  }
  if (removedRoots.size) {
    for (const key of Object.keys(nextUserMounts)) {
      const colon = key.indexOf(':');
      if (colon > 0 && removedRoots.has(key.slice(0, colon))) {
        delete nextUserMounts[key];
      }
    }
  }
  void relPrefix;
}

function configuredMountsForInput(input) {
  const map=new Map();
  const addRoots=roots=>{
    if (!roots || typeof roots!=='object') return;
    for (const [id,row] of Object.entries(roots)) {
      if (!row?.mounts || typeof row.mounts!=='object') continue;
      if (!map.has(id)) map.set(id,new Set());
      for (const slot of Object.keys(row.mounts)) map.get(id).add(slot);
    }
  };
  const cfg=parseEvalConfigOf(input);
  if (cfg) addRoots(cfg.roots);
  else if (input?.roots) addRoots(input.roots);
  return map;
}

export function extractMissingMounts(modules, diagnostics, input) {
  const list=Array.isArray(modules)?modules:[];
  const diags=Array.isArray(diagnostics)?diagnostics:[];
  const cfg=parseEvalConfigOf(input);
  const entryRoot=cfg?.single_cell?.root ?? cfg?.entry_root ?? input?.entryRoot ?? list[0]?.root ?? 'workspace';
  const configured=configuredMountsForInput(input);
  const isMounted=(root,slot)=>!!configured.get(root)?.has(slot);
  const out=[], seen=new Set();

  for (const d of diags) {
    if (d?.code!=='E4-9' || typeof d?.message!=='string') continue;
    const raw=d.message.startsWith('unmounted slot ')?d.message.slice('unmounted slot '.length).trim():d.message.trim();
    const slot=(raw.match(/^[A-Za-z0-9_-]+/)??[''])[0];
    if (!validMountSlot(slot)) continue;
    const stackTop=Array.isArray(d?.context?.stack)?d.context.stack.at(-1)?.name:null;
    const caller=d?.loc?.root ?? (typeof stackTop==='string' && stackTop.includes('/')?stackTop.split('/')[0]:null) ?? entryRoot;
    if (isMounted(caller,slot)) continue;
    const sig=caller+':'+slot;
    if (!seen.has(sig)) {
      seen.add(sig);
      out.push({root:caller,slot,key:caller===entryRoot?slot:sig,from_diagnostic:true});
    }
  }
  for (const m of list) {
    if (!m || typeof m.text!=='string' || !/\.lyk$/i.test(m.file ?? m.path ?? '')) continue;
    const caller=m.root ?? entryRoot;
    for (const slot of extractLoadSlots(m.text)) {
      if (isMounted(caller,slot)) continue;
      const sig=caller+':'+slot;
      if (!seen.has(sig)) {
        seen.add(sig);
        out.push({root:caller,slot,key:caller===entryRoot?slot:sig,from_diagnostic:false});
      }
    }
  }
  return out;
}

export function applyWebMount(input, slotKey, mountFiles, label = '') {
  if (!input || input.gdsFile || (input.readonly && !input.envelope)) {
    throw Error('Mounting folders is not supported for this read-only workspace');
  }
  const colon = slotKey.indexOf(':');
  const explicitCaller = colon > 0 ? slotKey.slice(0, colon) : null;
  const slot = colon > 0 ? slotKey.slice(colon + 1) : slotKey;
  if (!validMountSlot(slot)) throw Error(`Invalid mount slot: ${slotKey}`);

  const baseline = getSealedBaseline(input);
  const nextOwned = getOwnedFiles(input);
  const safeKey = slotKey.replace(/[^A-Za-z0-9_-]/g, '_');
  const dirPrefix = `${baseline.mountPrefix}/${safeKey}`;
  const filePrefix = `${dirPrefix}/`;

  const removing = !mountFiles;
  if (input.evalConfig) {
    const cfgRaw = input.files?.[input.evalConfig];
    const cfg = JSON.parse(decode(cfgRaw));
    if (!cfg || typeof cfg !== 'object' || !cfg.roots || typeof cfg.roots !== 'object') {
      throw Error('Invalid eval-config.json roots');
    }
    const entryRoot = cfg.single_cell?.root ?? cfg.entry_root;
    const caller = explicitCaller ?? entryRoot;
    if (!caller || !cfg.roots[caller]) throw Error(`Unknown caller root: ${caller}`);
    if (baseline.manifestMounts.get(caller)?.has(slot)) {
      throw Error(`Cannot override manifest-bound slot '${caller}:${slot}'`);
    }
    const nextFiles = {};
    for (const [k, v] of Object.entries(input.files ?? {})) {
      if (k.startsWith(filePrefix) && nextOwned.has(k)) {
        nextOwned.delete(k);
        continue;
      }
      nextFiles[k] = v;
    }
    if (!removing) {
      for (const [rel, bytes] of Object.entries(mountFiles)) {
        const clean = rel.replace(/^\/+/, '');
        if (!clean || clean.split('/').some((seg) => seg === '..' || seg.toLowerCase() === '.git')) continue;
        const dest = filePrefix + clean;
        const topLower = dest.split('/')[0].toLowerCase();
        if (baseline.sealedTopLower.has(topLower)) {
          throw Error(`Cannot mutate sealed directory '${dest.split('/')[0]}'`);
        }
        nextFiles[dest] = bytes;
        nextOwned.add(dest);
      }
    }
    const nextUserMounts = { ...(input.userMounts ?? {}) };
    if (removing) delete nextUserMounts[slotKey];
    else nextUserMounts[slotKey] = label || `@${slot}`;

    const cfgDirParts = input.evalConfig.split('/').slice(0, -1);
    const up = cfgDirParts.map(() => '..').join('/');
    const relDir = up ? `${up}/${dirPrefix}` : dirPrefix;
    const prevTarget = cfg.roots[caller].mounts?.[slot];
    if (removing) {
      if (cfg.roots[caller].mounts) {
        delete cfg.roots[caller].mounts[slot];
        if (!Object.keys(cfg.roots[caller].mounts).length) delete cfg.roots[caller].mounts;
      }
      pruneOrphanedWebMounts(cfg.roots, entryRoot, baseline, nextFiles, nextOwned, nextUserMounts, relDir);
    } else {
      let targetId = prevTarget && cfg.roots[prevTarget]?.path === relDir ? prevTarget : slot;
      if (cfg.roots[targetId] && cfg.roots[targetId].path !== relDir) {
        let n = 1;
        while (cfg.roots[`mount_${slot}_${n}`]) n++;
        targetId = `mount_${slot}_${n}`;
      }
      const existingMounts =
        prevTarget === targetId && cfg.roots[targetId]?.mounts
          ? structuredClone(cfg.roots[targetId].mounts)
          : undefined;
      cfg.roots[targetId] = existingMounts ? { path: relDir, mounts: existingMounts } : { path: relDir };
      cfg.roots[caller].mounts = { ...(cfg.roots[caller].mounts ?? {}), [slot]: targetId };
    }
    nextFiles[input.evalConfig] = JSON.stringify(cfg, null, 2);
    return {
      ...input,
      files: nextFiles,
      userMounts: nextUserMounts,
      _sealedBaseline: baseline,
      _sessionOwnedFiles: nextOwned
    };
  }

  const entryRoot = input.entryRoot ?? 'workspace';
  const caller = explicitCaller ?? entryRoot;
  if (baseline.manifestMounts.get(caller)?.has(slot)) {
    throw Error(`Cannot override manifest-bound slot '${caller}:${slot}'`);
  }
  const nextFiles = {};
  for (const [k, v] of Object.entries(input.files ?? {})) {
    if (k.startsWith(filePrefix) && nextOwned.has(k)) {
      nextOwned.delete(k);
      continue;
    }
    nextFiles[k] = v;
  }
  if (!removing) {
    for (const [rel, bytes] of Object.entries(mountFiles)) {
      const clean = rel.replace(/^\/+/, '');
      if (!clean || clean.split('/').some((seg) => seg === '..' || seg.toLowerCase() === '.git')) continue;
      const dest = filePrefix + clean;
      if (baseline.sealedTopLower.has(dest.split('/')[0].toLowerCase())) {
        throw Error(`Cannot mutate sealed directory '${dest.split('/')[0]}'`);
      }
      nextFiles[dest] = bytes;
      nextOwned.add(dest);
    }
  }
  const nextUserMounts = { ...(input.userMounts ?? {}) };
  if (removing) delete nextUserMounts[slotKey];
  else nextUserMounts[slotKey] = label || `@${slot}`;

  const nextRoots = structuredClone(input.roots ?? { [entryRoot]: { path: '.' } });
  if (!nextRoots[caller]) throw Error(`Unknown caller root: ${caller}`);
  const prevTarget = nextRoots[caller].mounts?.[slot];
  if (removing) {
    if (nextRoots[caller].mounts) {
      delete nextRoots[caller].mounts[slot];
      if (!Object.keys(nextRoots[caller].mounts).length) delete nextRoots[caller].mounts;
    }
    pruneOrphanedWebMounts(nextRoots, entryRoot, baseline, nextFiles, nextOwned, nextUserMounts, dirPrefix);
    const hasExtra =
      Object.keys(nextRoots).some((k) => k !== entryRoot) ||
      Object.keys(nextRoots[entryRoot]?.mounts ?? {}).length > 0;
    const out = {
      ...input,
      files: nextFiles,
      userMounts: nextUserMounts,
      _sealedBaseline: baseline,
      _sessionOwnedFiles: nextOwned
    };
    if (hasExtra) {
      out.roots = nextRoots;
      out.entryRoot = entryRoot;
    } else {
      delete out.roots;
      delete out.entryRoot;
    }
    return out;
  }

  let targetId = prevTarget && nextRoots[prevTarget]?.path === dirPrefix ? prevTarget : slot;
  if (nextRoots[targetId] && nextRoots[targetId].path !== dirPrefix) {
    let n = 1;
    while (nextRoots[`mount_${slot}_${n}`]) n++;
    targetId = `mount_${slot}_${n}`;
  }
  const existingMounts =
    prevTarget === targetId && nextRoots[targetId]?.mounts
      ? structuredClone(nextRoots[targetId].mounts)
      : undefined;
  nextRoots[targetId] = existingMounts ? { path: dirPrefix, mounts: existingMounts } : { path: dirPrefix };
  nextRoots[caller].mounts = { ...(nextRoots[caller].mounts ?? {}), [slot]: targetId };
  return {
    ...input,
    files: nextFiles,
    roots: nextRoots,
    entryRoot,
    userMounts: nextUserMounts,
    _sealedBaseline: baseline,
    _sessionOwnedFiles: nextOwned
  };
}

function parseQuotedAt(s, pos) {
  let i = pos;
  while (i < s.length && /\s/.test(s[i])) i++;
  const q = s[i];
  if (q !== '"' && q !== "'") return null;
  i++;
  let out = '';
  while (i < s.length) {
    const ch = s[i];
    if (ch === '\\' && i + 1 < s.length) {
      out += s[i + 1];
      i += 2;
      continue;
    }
    if (ch === q) return { value: out, next: i + 1 };
    out += ch;
    i++;
  }
  return null;
}

function scanBalancedAt(s, pos, open, close) {
  let i = pos;
  while (i < s.length && /\s/.test(s[i])) i++;
  if (s[i] !== open) return null;
  const start = i + 1;
  let depth = 1;
  let q = null;
  i++;
  while (i < s.length && depth > 0) {
    const ch = s[i];
    if (q) {
      if (ch === '\\' && i + 1 < s.length) {
        i += 2;
        continue;
      }
      if (ch === q) q = null;
    } else if (ch === '"' || ch === "'") {
      q = ch;
    } else if (ch === open) {
      depth++;
    } else if (ch === close) {
      depth--;
      if (depth === 0) return { inner: s.slice(start, i), next: i + 1 };
    }
    i++;
  }
  return null;
}

function skipExprValueAt(s, pos) {
  let i = pos;
  while (i < s.length && /\s/.test(s[i])) i++;
  const q = parseQuotedAt(s, i);
  if (q) return q.next;
  const blk =
    scanBalancedAt(s, i, '{', '}') ??
    scanBalancedAt(s, i, '[', ']') ??
    scanBalancedAt(s, i, '(', ')');
  if (blk) return blk.next;
  while (i < s.length && !',}])'.includes(s[i])) i++;
  return i;
}

function parseStringListAt(s, pos) {
  const single = parseQuotedAt(s, pos);
  if (single) return { values: [single.value], next: single.next };
  const blk = scanBalancedAt(s, pos, '[', ']') ?? scanBalancedAt(s, pos, '(', ')');
  if (!blk) return null;
  const values = [];
  let cur = 0;
  while (cur < blk.inner.length) {
    while (cur < blk.inner.length && /\s/.test(blk.inner[cur])) cur++;
    if (cur >= blk.inner.length) break;
    const item = parseQuotedAt(blk.inner, cur);
    if (!item) break;
    values.push(item.value);
    cur = item.next;
    while (cur < blk.inner.length && /\s/.test(blk.inner[cur])) cur++;
    if (blk.inner[cur] === ',') cur++;
    else break;
  }
  return { values, next: blk.next };
}

function parseNetlistDictInner(inner) {
  const out = { default_path: '' };
  let cur = 0;
  while (cur < inner.length) {
    while (cur < inner.length && /\s/.test(inner[cur])) cur++;
    if (cur >= inner.length) break;
    const keyTok = parseQuotedAt(inner, cur);
    if (!keyTok) break;
    cur = keyTok.next;
    while (cur < inner.length && /\s/.test(inner[cur])) cur++;
    if (inner[cur] !== ':') break;
    cur++;
    const k = keyTok.value;
    if (k === 'path') {
      const p = parseQuotedAt(inner, cur);
      if (p) {
        out.default_path = p.value;
        cur = p.next;
      } else {
        cur = skipExprValueAt(inner, cur);
      }
    } else if (k === 'roots') {
      const list = parseStringListAt(inner, cur);
      if (list) {
        if (list.values.length) out.roots = list.values;
        cur = list.next;
      } else {
        cur = skipExprValueAt(inner, cur);
      }
    } else if (k === 'format' || k === 'section' || k === 'md5') {
      const tok = parseQuotedAt(inner, cur);
      if (tok) {
        if (tok.value) out[k] = tok.value;
        cur = tok.next;
      } else {
        cur = skipExprValueAt(inner, cur);
      }
    } else {
      cur = skipExprValueAt(inner, cur);
    }
    while (cur < inner.length && /\s/.test(inner[cur])) cur++;
    if (inner[cur] === ',') cur++;
    else break;
  }
  return out;
}

function activeWebEntryName(input) {
  const cfg = parseEvalConfigOf(input);
  if (cfg?.single_cell) return null;
  const raw = cfg?.entry_name ?? input?.entryName ?? null;
  return typeof raw === 'string' && raw.trim() ? raw.trim() : null;
}

function stripLykComments(text) {
  return text
    .split(/\r?\n/)
    .map((line) => {
      let q = null;
      for (let i = 0; i < line.length; i++) {
        const ch = line[i];
        if (q) {
          if (ch === '\\') {
            i++;
            continue;
          }
          if (ch === q) q = null;
        } else if (ch === '"' || ch === "'") q = ch;
        else if (ch === '#') return line.slice(0, i);
      }
      return line;
    })
    .join('\n');
}

function parseNetlistMapInner(inner, out, seen, validName) {
  let cur = 0;
  while (cur < inner.length) {
    while (cur < inner.length && /\s/.test(inner[cur])) cur++;
    if (cur >= inner.length) break;
    const kTok = parseQuotedAt(inner, cur);
    if (!kTok) break;
    cur = kTok.next;
    while (cur < inner.length && /\s/.test(inner[cur])) cur++;
    if (inner[cur] !== ':') break;
    cur++;
    const strVal = parseQuotedAt(inner, cur);
    let entry = null;
    if (strVal) {
      entry = { name: kTok.value.trim(), default_path: strVal.value };
      cur = strVal.next;
    } else {
      const objVal = scanBalancedAt(inner, cur, '{', '}');
      if (!objVal) break;
      entry = { name: kTok.value.trim(), ...parseNetlistDictInner(objVal.inner) };
      cur = objVal.next;
    }
    if (entry && validName(entry.name) && !seen.has(entry.name)) {
      seen.add(entry.name);
      out.push(entry);
    }
    while (cur < inner.length && /\s/.test(inner[cur])) cur++;
    if (inner[cur] === ',') cur++;
    else break;
  }
}

function extractTopLevelDictConstants(cleaned) {
  const consts = new Map();
  const lines = [];
  let start = 0;
  for (let i = 0; i < cleaned.length; i++) {
    if (cleaned[i] === '\n') {
      lines.push([start, i]);
      start = i + 1;
    }
  }
  if (start < cleaned.length) lines.push([start, cleaned.length]);

  let li = 0;
  while (li < lines.length) {
    const [ls, le] = lines[li];
    const line = cleaned.slice(ls, le);
    if (!line || line[0] === ' ' || line[0] === '\t') {
      li++;
      continue;
    }
    const m = line.match(/^([A-Za-z_][A-Za-z0-9_]*)[ \t]*=(?!=)[ \t]*/);
    if (!m) {
      li++;
      continue;
    }
    const ident = m[1];
    const rhsStart = ls + m[0].length;
    const rhs = cleaned.slice(rhsStart, le).trim();
    if (rhs.startsWith('{')) {
      const blk = scanBalancedAt(cleaned, rhsStart, '{', '}');
      if (blk) {
        consts.set(ident, blk.inner);
        while (li < lines.length && lines[li][1] < blk.next) li++;
        li++;
        continue;
      }
    } else if (rhs.startsWith('(')) {
      const paren = scanBalancedAt(cleaned, rhsStart, '(', ')');
      if (paren) {
        const innerDict = scanBalancedAt(paren.inner, 0, '{', '}');
        if (innerDict && !paren.inner.slice(innerDict.next).trim()) {
          consts.set(ident, innerDict.inner);
        }
        while (li < lines.length && lines[li][1] < paren.next) li++;
        li++;
        continue;
      }
    } else if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(rhs) && consts.has(rhs)) {
      consts.set(ident, consts.get(rhs));
    }
    li++;
  }
  return consts;
}

function extractNetlistsFromChunk(decoratorArgs, body, topLevelDicts = null) {
  const out = [],
    seen = new Set();
  const validName = (n) => !!n && !/[\/\\\0]/.test(n) && n.trim() === n;
  let i = 0;
  let q = null;
  while (i < decoratorArgs.length) {
    const ch = decoratorArgs[i];
    if (q) {
      if (ch === '\\' && i + 1 < decoratorArgs.length) {
        i += 2;
        continue;
      }
      if (ch === q) q = null;
      i++;
      continue;
    }
    if (ch === '"' || ch === "'") {
      q = ch;
      i++;
      continue;
    }
    if (decoratorArgs.startsWith('netlists', i)) {
      const beforeOk = i === 0 || !/[A-Za-z0-9_]/.test(decoratorArgs[i - 1]);
      let after = i + 8;
      while (after < decoratorArgs.length && /\s/.test(decoratorArgs[after])) after++;
      if (beforeOk && decoratorArgs[after] === '=' && decoratorArgs[after + 1] !== '=') {
        let valStart = after + 1;
        while (valStart < decoratorArgs.length && /\s/.test(decoratorArgs[valStart])) valStart++;
        const dict = scanBalancedAt(decoratorArgs, valStart, '{', '}');
        if (dict) {
          parseNetlistMapInner(dict.inner, out, seen, validName);
          i = dict.next;
          continue;
        }
        const identMatch = decoratorArgs.slice(valStart).match(/^([A-Za-z_][A-Za-z0-9_]*)/);
        if (identMatch) {
          const ident = identMatch[1];
          const identEnd = valStart + ident.length;
          let peek = identEnd;
          while (peek < decoratorArgs.length && /\s/.test(decoratorArgs[peek])) peek++;
          const nextCh = decoratorArgs[peek];
          if ((nextCh === undefined || nextCh === ',' || nextCh === ')') && topLevelDicts?.has(ident)) {
            parseNetlistMapInner(topLevelDicts.get(ident), out, seen, validName);
          }
          i = identEnd;
          continue;
        }
      }
      i += 8;
      continue;
    }
    i++;
  }
  const callRe = /(?:^|[^A-Za-z0-9_])netlist\(\s*(['"])([^'"\/\\\0]+)\1/g;
  let m;
  while ((m = callRe.exec(body)) !== null) {
    const name = m[2].trim();
    if (validName(name) && !seen.has(name)) {
      seen.add(name);
      out.push({ name, default_path: '' });
    }
  }
  return out;
}

function isAtEntryPrefix(line) {
  if (!line.startsWith('@entry')) return false;
  const ch = line[6];
  return ch === undefined || ch === '(' || ch === ' ' || ch === '\t';
}

function scanEntryNetlistGroups(cleaned, topLevelDicts = null) {
  const lines = [];
  let start = 0;
  for (let i = 0; i < cleaned.length; i++) {
    if (cleaned[i] === '\n') {
      lines.push([start, i]);
      start = i + 1;
    }
  }
  if (start < cleaned.length) lines.push([start, cleaned.length]);

  const entries = [];
  let li = 0;
  while (li < lines.length) {
    const [ls, le] = lines[li];
    const line = cleaned.slice(ls, le);
    if (line.startsWith(' ') || line.startsWith('\t') || !isAtEntryPrefix(line)) {
      li++;
      continue;
    }
    let pos = ls + 6;
    while (pos < le && (cleaned[pos] === ' ' || cleaned[pos] === '\t')) pos++;
    let decoratorArgs = '';
    if (pos < le && cleaned[pos] === '(') {
      const blk = scanBalancedAt(cleaned, pos, '(', ')');
      if (!blk) {
        li++;
        continue;
      }
      decoratorArgs = blk.inner;
      while (li < lines.length && lines[li][1] < blk.next) li++;
      li++;
    } else {
      li++;
    }

    while (li < lines.length) {
      const [ds, de] = lines[li];
      const dl = cleaned.slice(ds, de);
      if (!dl.trim()) {
        li++;
        continue;
      }
      if (!dl.startsWith(' ') && !dl.startsWith('\t') && dl.startsWith('@')) {
        if (isAtEntryPrefix(dl)) break;
        const pIdx = dl.indexOf('(');
        if (pIdx >= 0) {
          const sBlk = scanBalancedAt(cleaned, ds + pIdx, '(', ')');
          if (sBlk) {
            while (li < lines.length && lines[li][1] < sBlk.next) li++;
            li++;
            continue;
          }
        }
        li++;
        continue;
      }
      break;
    }

    if (li >= lines.length) break;
    const [defS, defE] = lines[li];
    const defLine = cleaned.slice(defS, defE);
    if (defLine.startsWith(' ') || defLine.startsWith('\t')) continue;
    const defMatch = defLine.match(/^def[ \t]+([A-Za-z0-9_]+)/);
    if (!defMatch) continue;
    const fnName = defMatch[1];
    const bodyStart = defS;
    li++;
    while (li < lines.length) {
      const [bs, be] = lines[li];
      const bl = cleaned.slice(bs, be);
      if (bl.trim() && !bl.startsWith(' ') && !bl.startsWith('\t')) break;
      li++;
    }
    const bodyEnd = li < lines.length ? lines[li][0] : cleaned.length;
    entries.push([fnName, extractNetlistsFromChunk(decoratorArgs, cleaned.slice(bodyStart, bodyEnd), topLevelDicts)]);
  }
  return entries;
}

function sameNetlistDecl(a, b) {
  if (!a || !b) return false;
  if (
    (a.default_path ?? '') !== (b.default_path ?? '') ||
    (a.format ?? null) !== (b.format ?? null) ||
    (a.section ?? null) !== (b.section ?? null) ||
    (a.md5 ?? null) !== (b.md5 ?? null)
  ) {
    return false;
  }
  const ar = Array.isArray(a.roots) ? a.roots : [];
  const br = Array.isArray(b.roots) ? b.roots : [];
  if (ar.length !== br.length) return false;
  for (let i = 0; i < ar.length; i++) if (ar[i] !== br[i]) return false;
  return true;
}

export function extractEntryNetlists(text, entryName = null) {
  if (typeof text !== 'string') return [];
  const cleaned = stripLykComments(text);
  const topLevelDicts = extractTopLevelDictConstants(cleaned);
  const entries = scanEntryNetlistGroups(cleaned, topLevelDicts);
  const target = typeof entryName === 'string' && entryName.trim() ? entryName.trim() : null;

  if (target) {
    for (let i = entries.length - 1; i >= 0; i--) {
      if (entries[i][0] === target) return entries[i][1];
    }
    return [];
  }

  if (!entries.length) return extractNetlistsFromChunk(cleaned, cleaned, topLevelDicts);
  if (entries.length === 1) return entries[0][1];

  const order = [];
  const byName = new Map();
  for (const [, decls] of entries) {
    for (const decl of decls) {
      if (!byName.has(decl.name)) {
        order.push(decl.name);
        byName.set(decl.name, decl);
      } else {
        const existing = byName.get(decl.name);
        if (existing && !sameNetlistDecl(existing, decl)) {
          byName.set(decl.name, null);
        }
      }
    }
  }
  const out = [];
  for (const name of order) {
    const decl = byName.get(name);
    if (decl) out.push(decl);
  }
  return out;
}

export function extractMissingNetlists(modules, diagnostics, input) {
  const list = Array.isArray(modules) ? modules : [];
  const diags = Array.isArray(diagnostics) ? diagnostics : [];
  const hasE14 = diags.some((d) => d?.code === 'E14-1');
  const mapped = new Set(Object.keys(input?.userNetlists ?? {}));
  if (input?.netlistMap) for (const k of Object.keys(input.netlistMap)) mapped.add(k);
  const cfg = parseEvalConfigOf(input);
  if (cfg?.netlist_map && typeof cfg.netlist_map === 'object') {
    for (const k of Object.keys(cfg.netlist_map)) mapped.add(k);
  }
  const entryRoot = cfg?.single_cell?.root ?? cfg?.entry_root ?? input?.entryRoot ?? list[0]?.root ?? 'workspace';
  const entryFile = cfg?.single_cell?.file ?? cfg?.entry_file ?? input?.entryFile ?? list[0]?.file ?? '';
  const entryMod =
    list.find((m) => m?.path === input?.entryFile || (m?.root === entryRoot && m?.file === entryFile)) ?? list[0];
  const out = [],
    seen = new Set();
  for (const d of diags) {
    const ptr = d?.code === 'E14-1' ? d?.context?.json_pointer : null;
    if (typeof ptr === 'string' && ptr.startsWith('/netlist_map/')) {
      const name = ptr.slice('/netlist_map/'.length).split('/')[0];
      if (name && !input?.userNetlists?.[name] && !seen.has(name)) {
        seen.add(name);
        out.push({ name, default_path: '', from_diagnostic: true });
      }
    }
  }
  if (entryMod && typeof entryMod.text === 'string') {
    for (const item of extractEntryNetlists(entryMod.text, activeWebEntryName(input))) {
      if (input?.userNetlists?.[item.name]) continue;
      if (mapped.has(item.name) && !hasE14) continue;
      const existsLocally = !!findLocalWebNetlist(input, item);
      if (existsLocally && !hasE14) continue;
      if (!seen.has(item.name)) {
        seen.add(item.name);
        out.push({ name: item.name, default_path: item.default_path, from_diagnostic: hasE14 });
      } else {
        const hit = out.find((x) => x.name === item.name);
        if (hit && !hit.default_path) hit.default_path = item.default_path;
      }
    }
  }
  return out;
}

export function applyWebNetlist(input, name, fileName, bytes, source = 'manual', meta = null) {
  if (!input || input.gdsFile || (input.readonly && !input.envelope)) {
    throw Error('Mapping netlists is not supported for this read-only workspace');
  }
  if (!name || typeof name !== 'string' || /[\/\\\0]/.test(name)) {
    throw Error(`Invalid netlist name: ${name}`);
  }
  const baseline = getSealedBaseline(input);
  if (baseline.manifestNetlists.has(name)) {
    throw Error(`Cannot override manifest-bound netlist '${name}'`);
  }
  const nextOwned = getOwnedFiles(input);
  const safeName = name.replace(/[^A-Za-z0-9_-]/g, '_');
  const dirPrefix = `${baseline.netlistPrefix}/${safeName}`;
  const filePrefix = `${dirPrefix}/`;
  const nextFiles = {};
  for (const [k, v] of Object.entries(input.files ?? {})) {
    if (k.startsWith(filePrefix) && nextOwned.has(k)) {
      nextOwned.delete(k);
      continue;
    }
    nextFiles[k] = v;
  }
  const removing = !bytes;
  const cleanLeaf = removing ? '' : String(fileName || 'netlist.sp').split(/[\\/]/).pop() || 'netlist.sp';
  if (!removing) {
    const dest = filePrefix + cleanLeaf;
    if (baseline.sealedTopLower.has(dest.split('/')[0].toLowerCase())) {
      throw Error(`Cannot mutate sealed directory '${dest.split('/')[0]}'`);
    }
    nextFiles[dest] = bytes;
    nextOwned.add(dest);
  }

  const nextUserNetlists = { ...(input.userNetlists ?? {}) };
  const nextPathNetlists = { ...(input.pathNetlists ?? {}) };
  if (removing) {
    delete nextUserNetlists[name];
    delete nextPathNetlists[name];
  } else if (source === 'path') {
    delete nextUserNetlists[name];
    nextPathNetlists[name] = fileName || cleanLeaf;
  } else {
    delete nextPathNetlists[name];
    nextUserNetlists[name] = fileName || cleanLeaf;
  }

  const buildEntry = (rootsArr) => {
    const entry = { path: cleanLeaf, roots: rootsArr };
    if (source === 'path' && meta && typeof meta === 'object') {
      if (meta.format) entry.format = meta.format;
      if (meta.section) entry.section = meta.section;
      if (meta.md5) entry.md5 = meta.md5;
    }
    return entry;
  };

  if (input.evalConfig) {
    const cfg = JSON.parse(decode(nextFiles[input.evalConfig]));
    const cfgDirParts = input.evalConfig.split('/').slice(0, -1);
    const up = cfgDirParts.map(() => '..').join('/');
    const relDir = up ? `${up}/${dirPrefix}` : dirPrefix;
    if (removing) {
      if (cfg.netlist_map && typeof cfg.netlist_map === 'object') {
        delete cfg.netlist_map[name];
        if (!Object.keys(cfg.netlist_map).length) delete cfg.netlist_map;
      }
    } else {
      cfg.netlist_map = { ...(cfg.netlist_map ?? {}), [name]: buildEntry([relDir]) };
    }
    nextFiles[input.evalConfig] = JSON.stringify(cfg, null, 2);
    return {
      ...input,
      files: nextFiles,
      userNetlists: nextUserNetlists,
      pathNetlists: nextPathNetlists,
      _sealedBaseline: baseline,
      _sessionOwnedFiles: nextOwned
    };
  }

  const nextNetlistMap = { ...(input.netlistMap ?? {}) };
  if (removing) delete nextNetlistMap[name];
  else nextNetlistMap[name] = buildEntry([dirPrefix]);
  const out = {
    ...input,
    files: nextFiles,
    userNetlists: nextUserNetlists,
    pathNetlists: nextPathNetlists,
    _sealedBaseline: baseline,
    _sessionOwnedFiles: nextOwned
  };
  if (Object.keys(nextNetlistMap).length) out.netlistMap = nextNetlistMap;
  else delete out.netlistMap;
  return out;
}

export function applyWebGdsSearchPaths(input, searchPaths = []) {
  if (!input || input.gdsFile || input.envelope || input.readonly) return input;
  const baseline = getSealedBaseline(input);
  const nextOwned = getOwnedFiles(input);
  const gdsPrefixSlash = `${baseline.gdsPrefix}/`;
  const nextFiles = {};
  for (const [k, v] of Object.entries(input.files ?? {})) {
    if (k.startsWith(gdsPrefixSlash) && nextOwned.has(k)) {
      nextOwned.delete(k);
      continue;
    }
    nextFiles[k] = v;
  }
  const appendedDirs = [];
  const list = Array.isArray(searchPaths) ? searchPaths : [];
  for (let i = 0; i < list.length; i++) {
    const sp = list[i];
    if (!sp?.files || typeof sp.files !== 'object') continue;
    const rawId = typeof sp.id === 'string' && sp.id ? sp.id : `sp_${i + 1}`;
    const safeId = rawId.replace(/[^A-Za-z0-9_-]/g, '_') || `sp_${i + 1}`;
    const spDir = `${baseline.gdsPrefix}/${safeId}`;
    let wroteAny = false;
    for (const [rel, bytes] of Object.entries(sp.files)) {
      const parts = normalizeRelParts(rel);
      if (!parts || !parts.length) continue;
      if (!isGdsPath(parts[parts.length - 1])) continue;
      const dest = `${spDir}/${parts.join('/')}`;
      if (baseline.sealedTopLower.has(dest.split('/')[0].toLowerCase())) continue;
      nextFiles[dest] = bytes;
      nextOwned.add(dest);
      wroteAny = true;
    }
    if (wroteAny) appendedDirs.push(spDir);
  }

  if (input.evalConfig && nextFiles[input.evalConfig] !== undefined) {
    const cfg = JSON.parse(decode(nextFiles[input.evalConfig]));
    const cfgDirParts = input.evalConfig.split('/').slice(0, -1);
    const up = cfgDirParts.map(() => '..').join('/');
    const combined = [...baseline.manifestGdsSearchPaths];
    for (const d of appendedDirs) {
      const relDir = up ? `${up}/${d}` : d;
      if (!combined.includes(relDir)) combined.push(relDir);
    }
    if (combined.length) cfg.gds_search_paths = combined;
    else delete cfg.gds_search_paths;
    nextFiles[input.evalConfig] = JSON.stringify(cfg, null, 2);
    return {
      ...input,
      files: nextFiles,
      _sealedBaseline: baseline,
      _sessionOwnedFiles: nextOwned
    };
  }

  const combined = [...baseline.manifestGdsSearchPaths];
  for (const d of appendedDirs) {
    if (!combined.includes(d)) combined.push(d);
  }
  const out = {
    ...input,
    files: nextFiles,
    _sealedBaseline: baseline,
    _sessionOwnedFiles: nextOwned
  };
  if (combined.length) out.gdsPaths = combined;
  else delete out.gdsPaths;
  return out;
}

export function resolveWebPathNetlists(input, entryText, webLibrary) {
  const unique = new Map(),
    ambiguous = new Map();
  if (!input || !entryText || !Array.isArray(webLibrary?.searchPaths) || !webLibrary.searchPaths.length) {
    return { unique, ambiguous };
  }
  const baseline = getSealedBaseline(input);
  for (const decl of extractEntryNetlists(entryText, activeWebEntryName(input))) {
    const { name, default_path } = decl;
    if (!default_path) continue;
    if (baseline.manifestNetlists.has(name) || input.userNetlists?.[name]) continue;
    if (findLocalWebNetlist(input, decl)) continue;
    const cleanParts = normalizeRelParts(default_path);
    if (!cleanParts || !cleanParts.length) continue;
    const cleanRel = cleanParts.join('/');
    const meta =
      decl.format || decl.section || decl.md5
        ? {
            ...(decl.format ? { format: decl.format } : {}),
            ...(decl.section ? { section: decl.section } : {}),
            ...(decl.md5 ? { md5: decl.md5 } : {})
          }
        : null;
    const hits = [];
    for (let i = 0; i < webLibrary.searchPaths.length; i++) {
      const sp = webLibrary.searchPaths[i];
      if (!sp?.files || typeof sp.files !== 'object') continue;
      if (Object.hasOwn(sp.files, cleanRel)) {
        const spId = sp.id || `sp_${i + 1}`;
        hits.push({
          id: spId,
          spLabel: sp.label || spId,
          rel: cleanRel,
          label: `${sp.label || spId}/${cleanRel}`,
          fileName: cleanRel.split('/').pop() || cleanRel,
          bytes: sp.files[cleanRel],
          meta
        });
      }
    }
    if (hits.length === 1) unique.set(name, hits[0]);
    else if (hits.length >= 2) ambiguous.set(name, hits);
  }
  return { unique, ambiguous };
}

export function buildWebAssembly(input, modules, diagnostics, runtimeMissingNetlists = [], webLibrary = null) {
  if (!input || input.gdsFile) return null;
  const list=Array.isArray(modules)?modules:[];
  const diags=Array.isArray(diagnostics)?diagnostics:[];
  const baseline=getSealedBaseline(input);
  const cfg=parseEvalConfigOf(input);
  const kind=input.envelope ? 'envelope' : input.evalConfig ? 'config' : 'file';
  const entryRoot=cfg?.single_cell?.root ?? cfg?.entry_root ?? input.entryRoot ?? list[0]?.root ?? 'workspace';
  const entryFile=cfg?.single_cell?.file ?? cfg?.entry_file ?? input.entryFile ?? list[0]?.file ?? '';
  const canPatch=!input.readonly || !!input.envelope;

  const mounts=[];
  const rootsObj=cfg?.roots ?? input.roots ?? {};
  for (const [caller,row] of Object.entries(rootsObj)) {
    if (!row?.mounts || typeof row.mounts!=='object') continue;
    for (const [slot,target] of Object.entries(row.mounts)) {
      const key=caller===entryRoot ? slot : `${caller}:${slot}`;
      const isManifest=!!baseline.manifestMounts.get(caller)?.has(slot);
      mounts.push({
        root:caller,
        slot,
        key,
        target_root:target,
        path:isManifest ? (rootsObj[target]?.path ?? '') : (input.userMounts?.[key] ?? rootsObj[target]?.path ?? ''),
        source:isManifest ? 'manifest' : 'manual'
      });
    }
  }

  const requestedBySlot=new Map();
  for (const m of list) {
    if (!m || typeof m.text!=='string' || !/\.lyk$/i.test(m.file ?? m.path ?? '')) continue;
    const caller=m.root ?? entryRoot;
    for (const {slot,rel} of extractLoadRefs(m.text)) {
      const k=caller+':'+slot;
      if (!requestedBySlot.has(k)) requestedBySlot.set(k,[]);
      const arr=requestedBySlot.get(k);
      if (rel && !arr.includes(rel)) arr.push(rel);
    }
  }

  const libRoots=Array.isArray(webLibrary?.roots) ? webLibrary.roots : [];
  const missingMounts=extractMissingMounts(list,diags,input).map(m=>{
    const reqFiles=requestedBySlot.get(`${m.root}:${m.slot}`) ?? [];
    const candidates=libRoots.map(r=>{
      const matchedFiles=reqFiles.filter(rel=>r.files && Object.hasOwn(r.files,rel));
      const slotHint=Array.isArray(r.slots) && r.slots.includes(m.slot);
      return {
        id:r.id,
        label:r.label,
        path:r.label,
        matched:matchedFiles.length>0 || slotHint,
        matched_files:matchedFiles
      };
    }).sort((a,b)=>b.matched_files.length-a.matched_files.length || Number(b.matched)-Number(a.matched));
    return {...m,requested_files:reqFiles,candidates};
  });

  const entryMod =
    list.find((m) => m?.path === input.entryFile || (m?.root === entryRoot && m?.file === entryFile)) ?? list[0];
  const pathRes = resolveWebPathNetlists(input, entryMod?.text ?? '', webLibrary);
  const rtMissingMap = new Map((runtimeMissingNetlists ?? []).map((m) => [m.name, m.declared_path ?? '']));
  const declaredList = extractEntryNetlists(entryMod?.text ?? '', activeWebEntryName(input));
  const order = [],
    declaredMap = new Map(),
    declaredObjMap = new Map();
  const addNl = (n, p, decl = null) => {
    if (!order.includes(n)) order.push(n);
    if (p && !declaredMap.has(n)) declaredMap.set(n, p);
    if (decl && !declaredObjMap.has(n)) declaredObjMap.set(n, decl);
  };
  for (const n of baseline.manifestNetlists) addNl(n, cfg?.netlist_map?.[n]?.path ?? '');
  for (const decl of declaredList) addNl(decl.name, decl.default_path, decl);
  for (const [n, p] of rtMissingMap) addNl(n, p);
  for (const n of Object.keys(input.userNetlists ?? {})) addNl(n, '');

  const hasE14 = diags.some((d) => d?.code === 'E14-1');
  const netlists = [],
    missingNetlists = [];
  for (const name of order) {
    const declared_path = declaredMap.get(name) ?? '';
    const declObj = declaredObjMap.get(name) ?? { name, default_path: declared_path };
    const runtimeMissing = rtMissingMap.has(name);
    const ambig = (pathRes.ambiguous.get(name) ?? []).map((c) => ({
      id: c.id,
      label: c.label,
      rel: c.rel
    }));
    if (baseline.manifestNetlists.has(name)) {
      const src = runtimeMissing ? 'missing' : 'manifest';
      const entryCfg = cfg?.netlist_map?.[name];
      netlists.push({
        name,
        declared_path: declared_path || entryCfg?.path || '',
        resolved_path: entryCfg?.path ?? declared_path,
        source: src,
        candidates: ambig
      });
      if (runtimeMissing) {
        missingNetlists.push({
          name,
          declared_path: declared_path || entryCfg?.path || '',
          candidates: ambig,
          manifest_bound: true
        });
      }
    } else if (input.userNetlists?.[name]) {
      netlists.push({ name, declared_path, resolved_path: input.userNetlists[name], source: 'manual', candidates: [] });
    } else if (input.pathNetlists?.[name]) {
      netlists.push({ name, declared_path, resolved_path: input.pathNetlists[name], source: 'path', candidates: [] });
    } else {
      const localKey = !runtimeMissing && !hasE14 ? findLocalWebNetlist(input, declObj) : null;
      if (localKey) {
        netlists.push({ name, declared_path, resolved_path: localKey, source: 'workspace', candidates: [] });
      } else {
        netlists.push({ name, declared_path, resolved_path: null, source: 'missing', candidates: ambig });
        missingNetlists.push({
          name,
          declared_path,
          candidates: ambig,
          from_diagnostic: runtimeMissing || hasE14,
          manifest_bound: false
        });
      }
    }
  }

  const gdsSearchPaths = [];
  for (const p of baseline.manifestGdsSearchPaths) gdsSearchPaths.push({ path: String(p), source: 'manifest' });
  if (!input.envelope && !input.readonly) {
    for (const sp of webLibrary?.searchPaths ?? []) {
      gdsSearchPaths.push({ path: sp.label || sp.id || '', source: 'library' });
    }
  }

  return {
    schema:'laylark.eval_config',
    schema_version:'0.2',
    kind,
    can_patch_mounts:canPatch,
    can_patch_netlists:canPatch,
    can_export_config:!input.envelope && !input.readonly,
    entry:{
      root:entryRoot,
      file:entryFile,
      entry_name:cfg?.entry_name ?? input.entryName ?? null,
      single_cell:cfg?.single_cell!=null
    },
    mounts,
    missing_mounts:missingMounts,
    netlists,
    missing_netlists:missingNetlists,
    gds_search_paths:gdsSearchPaths
  };
}

export function exportWebEvalConfig(input) {
  if (!input || input.gdsFile || input.envelope || input.readonly) {
    throw Error('Exporting eval-config.json is only supported for local .lyk or eval-config.json workspaces');
  }
  const existing = parseEvalConfigOf(input);
  const doc = existing
    ? structuredClone(existing)
    : {
        schema: 'laylark.eval_config',
        schema_version: '0.2',
        entry_root: input.entryRoot ?? 'workspace',
        entry_file: input.entryFile ?? 'main.lyk',
        roots: structuredClone(input.roots ?? { [input.entryRoot ?? 'workspace']: { path: '.' } })
      };
  doc.schema = 'laylark.eval_config';
  doc.schema_version = '0.2';
  if (!existing && input.entryName) doc.entry_name = input.entryName;
  if (!existing && input.netlistMap && Object.keys(input.netlistMap).length) {
    doc.netlist_map = structuredClone(input.netlistMap);
  }
  if (!existing && Array.isArray(input.gdsPaths) && input.gdsPaths.length) {
    doc.gds_search_paths = structuredClone(input.gdsPaths);
  }
  return JSON.stringify(doc, null, 2);
}

export function webEvalConfigUsesVirtualPaths(input, jsonText) {
  if (typeof jsonText !== 'string' || !jsonText) return false;
  const baseline = input?._sealedBaseline;
  if (baseline) {
    for (const prefix of [baseline.mountPrefix, baseline.netlistPrefix, baseline.gdsPrefix]) {
      if (prefix && jsonText.includes(`${prefix}/`)) return true;
    }
  }
  return /__viewer_(?:mounts|netlists|gds)_\d+\//.test(jsonText);
}

// Build draft permissions before load/record can fail. A nested grant wins
// over a broader primary root. An ambiguous alias stays locked.
export function drafts(input,includeText=true) {
  if (input?.gdsFile && !input.evalConfig && !input.entryFile) return {modules:[],roots:[],entry:-1};
  const {files,evalConfig}=input;
  const text=path=>includeText?decode(files[path]):undefined;
  const paths=Object.keys(files).filter(p=>/\.lyk$/i.test(p) || p===evalConfig);
  const fallback=()=>paths.map(path=>({path,file:path,root:'workspace',
    readonly:!!evalConfig || !!input.readonly || !!input.envelope,text:text(path)}));
  if (!evalConfig && !input.roots) return {modules:fallback(),roots:[],entry:paths.indexOf(input.entryFile)};
  let config=null;
  if (evalConfig) {
    try { config=JSON.parse(decode(files[evalConfig])); } catch { config=null; }
    if (!config?.roots) return {modules:fallback(),roots:[],entry:paths.indexOf(evalConfig)};
  } else {
    config={roots:input.roots,entry_root:input.entryRoot ?? 'workspace',entry_file:input.entryFile};
  }
  const primary=config.entry_root??config.single_cell?.root;
  const entryFile=config.entry_file??config.single_cell?.file;
  const roots=[];
  for (const [id,grant] of Object.entries(config.roots)) {
    if (typeof grant?.path!=='string') continue;
    const parts=evalConfig?evalConfig.split('/').slice(0,-1):[];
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

export const DEFAULT_EVAL_TIMEOUT_MS = 30000;
export const DEFAULT_START_TIMEOUT_MS = 90000;

export function guarded(
  make = () => new Worker(new URL('./runtime-worker.js', import.meta.url), { type: 'module' }),
  ms = DEFAULT_EVAL_TIMEOUT_MS,
  startMs = undefined
) {
  const evalTimeoutMs = ms;
  const startTimeoutMs = startMs ?? (ms < DEFAULT_EVAL_TIMEOUT_MS ? ms : DEFAULT_START_TIMEOUT_MS);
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
      const isStart=method==='start';
      const timeoutMs=isStart ? startTimeoutMs : evalTimeoutMs;
      let timer,patchError=null;
      const finish=()=>{
        clearTimeout(timer);
        if (reqToken!=null && activeToken===reqToken) activeToken=null;
      };
      const fail=e=>{
        finish();
        reset();
        const msg=e && typeof e.message==='string' && e.message
          ? e.message
          : (isStart ? 'WebAssembly worker failed to start' : 'WebAssembly worker crashed');
        const err=Error(msg);
        if (e?.code) err.code=e.code;
        else if (isStart) err.code='WASM_LOAD';
        reject(err);
      };
      const arm=()=>{
        clearTimeout(timer);
        timer=setTimeout(()=>fail(Object.assign(
          Error(isStart ? 'Runtime startup timed out · worker restarted' : 'Evaluation timed out · worker restarted'),
          {code:isStart ? 'WASM_START_TIMEOUT' : 'EVAL_TIMEOUT'}
        )),timeoutMs);
      };
      if (reqToken!=null) activeToken=reqToken;
      arm();
      worker.onerror=fail;
      worker.onmessageerror=()=>fail(Object.assign(
        Error('WebAssembly worker message error'),
        {code:isStart ? 'WASM_LOAD' : 'WORKER_ERROR'}
      ));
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
        else if (data.error) {
          if (isStart) reset();
          const err=Object.assign(Error(data.error.message || (isStart ? 'WebAssembly runtime failed to start' : 'Worker error')),data.error);
          if (isStart && !err.code) err.code='WASM_LOAD';
          reject(err);
        }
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
    let recordInput={...cleanInput,allowMissingNetlists:input.allowMissingNetlists ?? true};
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
        if (!input.entryName && entries.length>1) recordInput={...recordInput,entryName:chosen};
      }
    }
    const info=await this.call('record',recordInput);
    this.update(await this.call('state'));
    this.info=info;
    const missingNetlists=Array.isArray(info?.missing_netlists) && info.missing_netlists.length
      ? info.missing_netlists
      : null;
    if (missingNetlists) load.missing_netlists=missingNetlists;
    const status={generation:this.stamp.revision,...(missingNetlists?{missing_netlists:missingNetlists}:{})};
    const result={load,status};
    for (const k of ['manifest','report','evidence','inventory']) {
      const b=await this.call('artifact',k);
      result[k]=JSON.parse(new TextDecoder().decode(b));
    }
    return result;
  }
  gds() {
    if (Array.isArray(this.info?.missing_netlists) && this.info.missing_netlists.length) {
      const names=this.info.missing_netlists.map(m=>m.name).join(', ');
      return Promise.reject(Error(`Cannot export GDS while netlists are missing (${names}).`));
    }
    return this.#foreground(()=>this.call('artifact','gds'));
  }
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
