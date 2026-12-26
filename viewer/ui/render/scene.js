import {IDENT,MAX_INST,arrayBox,hasAbsSubtree,worldBox,xbox} from './geometry.js';
import {decodeOriginsMeta} from './display-filter.js';
// The I-06 content index binds node IDs and page ranges to the companion
// GDS stream. Read only names, physical layer pairs and placement metadata.
// All display primitives and element identities come from LLDB.
const utf8=new TextDecoder();
const utf8Enc=new TextEncoder();
const hex=b=>Array.from(b,x=>x.toString(16).padStart(2,'0')).join('');
const name=b=>hex(b.at(-1)===0?b.subarray(0,-1):b);
const logical=n=>n.bytes_hex??hex(utf8Enc.encode(n.utf8));
const data=b=>new DataView(b.buffer,b.byteOffset,b.length);
function extendPoint(obj,x,y) {
  const b=obj.bbox;
  if (!b) {
    obj.bbox=[x,y,x,y];
    return;
  }
  if (x<b[0]) b[0]=x;
  if (y<b[1]) b[1]=y;
  if (x>b[2]) b[2]=x;
  if (y>b[3]) b[3]=y;
}
function extendBox(obj,src) {
  const b=obj.bbox;
  if (!b) {
    obj.bbox=[src[0],src[1],src[2],src[3]];
    return;
  }
  if (src[0]<b[0]) b[0]=src[0];
  if (src[1]<b[1]) b[1]=src[1];
  if (src[2]>b[2]) b[2]=src[2];
  if (src[3]>b[3]) b[3]=src[3];
}
function gdsReal8(g,at) {
  const b0=g.getUint8(at);
  let mant=0;
  for (let i=1;i<8;i++) mant=mant*256+g.getUint8(at+i);
  if (!mant) return 0;
  const sign=b0&128?-1:1, exp=(b0&127)-64;
  return sign*(mant/72057594037927936)*Math.pow(16,exp);
}
// Decode an 8-byte GDSII REAL8 into an exact BigInt when its mathematical value is an exact
// integer, or null when fractional. Avoids IEEE-754 53-bit rounding drift on 56-bit mantissas.
export function gdsReal8ExactInt(g,at) {
  const b0=g.getUint8(at);
  let mant=0n;
  for (let i=1;i<8;i++) mant=(mant<<8n)|BigInt(g.getUint8(at+i));
  if (mant===0n) return 0n;
  const neg=(b0&0x80)!==0, exp=(b0&0x7f)-64, shift=4*exp-56;
  if (shift>=0) {
    const val=mant<<BigInt(shift);
    return neg?-val:val;
  }
  const k=BigInt(-shift);
  if (k>56n || (mant&((1n<<k)-1n))!==0n) return null;
  const val=mant>>k;
  return neg?-val:val;
}
export const I64_MIN=-(1n<<63n);
export const I64_MAX=(1n<<63n)-1n;
export const fitsI64=v=>v>=I64_MIN && v<=I64_MAX;
const normZero=x=>x===0?0:x;
// Exact row-major D4 composition matching laylark-view Orientation::child.
// Reflects local Y first, then rotates by exact angle in {0, 90, 180, 270}.
export function d4Child(L,ref) {
  const strans=ref?.strans??0;
  if (!Number.isInteger(strans) || (strans&~0x8006)!==0) return null;
  if (ref?.magExact!==undefined) {
    if (ref.magExact!==1n) return null;
  } else if (ref?.mag!=null && ref.mag!==1) {
    return null;
  }
  let deg;
  if (ref?.angleExact!==undefined) {
    if (ref.angleExact===null) return null;
    deg=Number(((ref.angleExact%360n)+360n)%360n);
  } else {
    const ang=ref?.angle??0;
    if (!Number.isFinite(ang) || !Number.isInteger(ang)) return null;
    deg=((ang%360)+360)%360;
  }
  let cos,sin;
  if (deg===0) { cos=1; sin=0; }
  else if (deg===90) { cos=0; sin=1; }
  else if (deg===180) { cos=-1; sin=0; }
  else if (deg===270) { cos=0; sin=-1; }
  else return null;
  const mirror=(strans&0x8000)!==0?-1:1;
  const [a,b,c,d]=L;
  if ((strans&2)!==0) {
    const parity=a*d-b*c<0?-mirror:mirror;
    return [normZero(cos),normZero(-sin*parity),normZero(sin),normZero(cos*parity)];
  }
  return [
    normZero(a*cos+b*sin),
    normZero((b*cos-a*sin)*mirror),
    normZero(c*cos+d*sin),
    normZero((d*cos-c*sin)*mirror)
  ];
}
// Exact integer origin and AREF step vectors (in parent axes) matching laylark-serve pages.rs.
export function arefSteps(ref) {
  if (ref?.cols==null && ref?.rows==null) {
    const ox=ref?.origin?ref.origin[0]:ref?.m?.[4]??0;
    const oy=ref?.origin?ref.origin[1]:ref?.m?.[5]??0;
    if (!Number.isSafeInteger(ox) || !Number.isSafeInteger(oy)) return null;
    return {cols:1,rows:1,ox:BigInt(ox),oy:BigInt(oy),dcx:0n,dcy:0n,drx:0n,dry:0n};
  }
  const cols=ref.cols, rows=ref.rows;
  if (!Number.isInteger(cols) || !Number.isInteger(rows) || cols<=0 || rows<=0) return null;
  if (ref.arefPoints) {
    const [[ox,oy],[cx,cy],[rx,ry]]=ref.arefPoints;
    if (![ox,oy,cx,cy,rx,ry].every(Number.isSafeInteger)) return null;
    const oxb=BigInt(ox), oyb=BigInt(oy), cb=BigInt(cols), rb=BigInt(rows);
    const scx=BigInt(cx)-oxb, scy=BigInt(cy)-oyb;
    const srx=BigInt(rx)-oxb, sry=BigInt(ry)-oyb;
    if (scx%cb!==0n || scy%cb!==0n || srx%rb!==0n || sry%rb!==0n) return null;
    return {cols,rows,ox:oxb,oy:oyb,dcx:scx/cb,dcy:scy/cb,drx:srx/rb,dry:sry/rb};
  }
  const ox=ref.origin?ref.origin[0]:ref.m?.[4]??0;
  const oy=ref.origin?ref.origin[1]:ref.m?.[5]??0;
  const dcx=ref.dc?.[0]??0, dcy=ref.dc?.[1]??0;
  const drx=ref.dr?.[0]??0, dry=ref.dr?.[1]??0;
  if (![ox,oy,dcx,dcy,drx,dry].every(Number.isSafeInteger)) return null;
  return {cols,rows,ox:BigInt(ox),oy:BigInt(oy),dcx:BigInt(dcx),dcy:BigInt(dcy),drx:BigInt(drx),dry:BigInt(dry)};
}
export function isD4BitmapRef(ref) {
  return d4Child([1,0,0,1],ref)!==null && arefSteps(ref)!==null;
}
export function refMatrix(strans,mag,angle,tx,ty,angleExact=null) {
  const m=mag>0?mag:1, ry=strans&0x8000?-1:1;
  const deg=angleExact!=null
    ? Number(((angleExact%360n)+360n)%360n)
    : ((angle%360)+360)%360;
  let c,s;
  if (deg===0) { c=1;s=0; }
  else if (deg===90) { c=0;s=1; }
  else if (deg===180) { c=-1;s=0; }
  else if (deg===270) { c=0;s=-1; }
  else { const rad=deg*Math.PI/180; c=Math.cos(rad); s=Math.sin(rad); }
  return [normZero(m*c),normZero(m*s),normZero(-m*s*ry),normZero(m*c*ry),tx,ty];
}

export function inventoryRef(node,r) {
  const magExact=r.magExact==null?null:BigInt(r.magExact);
  const angleExact=r.angleExact==null?null:BigInt(r.angleExact);
  const strans=r.strans??0, mag=r.mag??1, angle=r.angle??0;
  const origin=r.origin??[0,0];
  const ref={
    ordinal:String(r.ordinal),
    src:node+'/'+r.ordinal,
    s:r.s,
    strans,
    origin,
    mag,
    magExact,
    angle,
    angleExact,
    m:refMatrix(strans,mag,angle,origin[0],origin[1],angleExact)
  };
  if (strans || mag!==1 || angle!==0 || magExact!==1n || angleExact!==0n) ref.transformed=true;
  if (r.cols) {
    ref.cols=r.cols;
    ref.rows=r.rows;
    ref.arefPoints=r.arefPoints;
    const [[ox,oy],[cx,cy],[rx,ry]]=r.arefPoints;
    ref.dc=[(cx-ox)/r.cols,(cy-oy)/r.cols];
    ref.dr=[(rx-ox)/r.rows,(ry-oy)/r.rows];
  }
  if (r.place_seq!=null) ref.place_seq=r.place_seq;
  if (r.flatten_copy!=null) ref.flatten_copy=r.flatten_copy;
  ref.unsupportedBitmap=!isD4BitmapRef(ref);
  return ref;
}

// Keep the array API used by navigation, picking and geometry, including
// indexed access, without constructing one matrix/object per SREF.
export function inventoryRefs(node, refs=[], packed) {
  const exceptions=(refs ?? []).map(r=>inventoryRef(node,r));
  if (!packed?.length) return exceptions;
  if (packed.length%5 || !packed.every(Number.isSafeInteger)) throw Error('Invalid compact SREFs');
  const Type=packed.every(v=>v===(v|0)) ? Int32Array : Float64Array;
  const data=new Type(packed), n=data.length/5, length=n+exceptions.length;
  // Both wire lists retain ordinal order. Merge only their indices.
  const order=exceptions.length ? new Int32Array(length) : null;
  if (order) {
    let i=0,j=0;
    for (let k=0;k<length;k++) {
      order[k]=j>=exceptions.length || (i<n && data[i*5]<Number(exceptions[j].ordinal)) ? i++ : ~j++;
    }
  }
  const index=i=>order ? order[i] : i;
  const childAt=i=>{
    const j=index(i);
    return j<0 ? exceptions[~j].s : data[5*j+1];
  };
  const absoluteAt=i=>{
    const j=index(i);
    return j<0 ? exceptions[~j].strans&6 : data[5*j+2]&8;
  };
  function at(i) {
    const j=index(i);
    if (j<0) return exceptions[~j];
    const p=j*5,flags=data[p+2],angle=(flags&3)*90;
    const strans=(flags&4?0x8000:0)|(flags&8?2:0),x=data[p+3],y=data[p+4];
    const ordinal=String(data[p]);
    return {ordinal,src:node+'/'+ordinal,s:data[p+1],strans,origin:[x,y],mag:1,magExact:1n,
      angle,angleExact:BigInt(angle),m:refMatrix(strans,1,angle,x,y),unsupportedBitmap:false,
      ...(flags?{transformed:true}:{})};
  }
  const valid=key=>typeof key==='string' && Number.isInteger(+key) && +key>=0 && +key<length;
  return new Proxy([],{
    get(target,key) {
      if (key==='length') return length;
      if (key==='childAt') return childAt;
      if (key==='absoluteAt') return absoluteAt;
      if (key==='exceptions') return exceptions;
      if (key==='srefs') return data;
      return valid(key) ? at(+key) : target[key];
    },
    has:(target,key)=>valid(key) || key in target
  });
}

export function inventory({record,gds,manifest,evidence,inventory:prebuilt}) {
  if (prebuilt) {
    const structs=[];
    for (const item of prebuilt.structs ?? []) {
      const physical=new Map();
      for (const [k,arr] of Object.entries(item.physical ?? {})) {
        physical.set(Number(k),new Set(arr));
      }
      const refs=inventoryRefs(item.node,item.refs,item.srefs);
      const bbox=item.bbox?item.bbox.slice():null;
      const ownBbox=item.ownBbox?item.ownBbox.slice():null;
      structs[item.node]={
        node:item.node,
        name:item.name,
        ...(item.nameHex?{nameHex:item.nameHex}:{}),
        segment:item.segment,
        ...(item.external?{external:true}:{}),
        ...(item.originsDigest?{originsDigest:item.originsDigest}:{}),
        ...(Array.isArray(item.pinRanges)?{pinRanges:item.pinRanges.map(([a,b])=>[BigInt(a),BigInt(b)])}:{}),
        pages:item.pages,
        ranges:item.ranges??[],
        layerElements:item.layerElements,
        diskSubtreeElements:item.diskSubtreeElements,
        physical,
        ...(Array.isArray(item.pageBounds)?{pageBounds:item.pageBounds.map(b=>b?b.slice():null)}:{}),
        ...(Array.isArray(item.layerRuns)?{layerRuns:item.layerRuns.map(([a,b,li])=>[BigInt(a),BigInt(b),li])}:{}),
        ...(Array.isArray(item.diskLayers)?{diskLayers:new Set(item.diskLayers)}:{}),
        ...(Array.isArray(item.virtualFlattens)?{virtualFlattens:item.virtualFlattens.map(vf=>({
          donor:vf.donor,
          first:vf.first,
          count:vf.count,
          m:vf.m.slice(),
          ...(Array.isArray(vf.skipped)?{skipped:vf.skipped.slice()}:{}),
          ...(vf.flatSegment?{flatSegment:vf.flatSegment}:{})
        }))}:{}),
        refs,
        refsOnDisk:!!item.refsOnDisk,
        refCount:item.refCount??refs.length,
        elements:[],
        layers:[],
        texts:[],
        bbox,
        ownBbox,
        ...(bbox?{anchor:bbox.slice(0,2)}:{})
      };
    }
    for (const s of structs) if (s) hasAbsSubtree(structs,s.node);
    const absMemo=new Map();
    for (const s of structs) if (s?.hasAbs && !s.refsOnDisk) {
      const wb=worldBox(structs,s.node,IDENT,absMemo);
      if (wb) {
        s.bbox=wb;
        s.anchor=wb.slice(0,2);
      }
    }
    const roots=prebuilt.roots??[];
    if (!roots.length || roots.some(id=>!structs[id])) throw Error('Missing submission root');
    return {
      structs,
      roots,
      layers:(prebuilt.layers??[]).map(ld=>({ld})),
      tiles:[],
      refsOnDisk:structs.some(s=>s?.refsOnDisk),
      hasInventory:true,
      inventoryMeta:{
        nonD4:prebuilt.nonD4??0,
        fractionalArrays:prebuilt.fractionalArrays??0,
        maxArray:prebuilt.maxArray??0,
        largeArrays:prebuilt.largeArrays??0
      }
    };
  }
  const d=data(record),g=data(gds);
  const u=i=>d.getUint32(i,true),long=i=>Number(d.getBigUint64(i,true));
  if (u(0)!==0x43524c4c || u(4)!==1) throw Error('Invalid LLRC');
  const table=Math.ceil((12+u(8))/8)*8;
  const blocks=Array.from({length:u(table)},(_,i)=>{
    const p=table+8+i*24;
    return {kind:u(p),start:long(p+8),length:long(p+16)};
  });
  let p=blocks.find(b=>b.kind===2).start;
  if (u(p)!==1) throw Error('Unknown content index');
  const n=u(p+4), structs=[],names=new Map(),pairs=new Map();
  p+=8;
  for (let i=0;i<n;i++) {
    const node=u(p),segment=hex(record.subarray(p+4,p+36)),start=long(p+36),pages=u(p+44);
    p+=48;
    const s={node,segment,refs:[],texts:[],layers:[],pages,physical:new Map()};
    structs[node]=s;
    const breaks=Array.from({length:pages},(_,j)=>long(p+16*j+8));
    p+=pages*16;
    let layer,ref,ldKey,element,kind,page=0,ordinal=0;
    s.elements=[];
    s.ranges=breaks.map(()=>[Infinity,-1]);
    const pageBounds=pages>16?Array.from({length:pages},()=>null):null;
    const pageUncullable=pages>16?new Uint8Array(pages):null;
    for (let a=start;a<gds.length;) {
      const len=g.getUint16(a),tag=gds[a+2],v=a+4;
      if (len<4 || a+len>gds.length) throw Error('Invalid GDS record');
      if (tag===7) break;
      if (tag===6) {
        const bytes=gds.subarray(v,a+len);
        names.set(name(bytes),node);
        s.name=utf8.decode(bytes).replace(/\0$/,'');
      }
      while (page<pages && a>=breaks[page]) page++;
      if (tag===8 || tag===9 || tag===12 || tag===45) kind=tag===8?'Boundary':tag===9?'Path':tag===12?'Text':'Box';
      if (tag===13) layer=g.getUint16(v);
      if (tag===14 || tag===22 || tag===42 || tag===46) {
        const ld=[layer,g.getUint16(v)];
        ldKey=String(ld);
        pairs.set(ldKey,ld);
        if (!s.physical.has(page)) s.physical.set(page,new Set());
        s.physical.get(page).add(ldKey);
      }
      if (tag===15 && pageUncullable && page<pages && g.getInt32(v)<0) pageUncullable[page]=1;
      if (tag===10 || tag===11) ref={ordinal:String(ordinal),src:node+'/'+ordinal,strans:0,mag:1,angle:0,magExact:1n,angleExact:0n};
      if (ref && tag===18) ref.key=name(gds.subarray(v,a+len));
      if (ref && tag===19) { ref.cols=g.getUint16(v); ref.rows=g.getUint16(v+2); }
      if (ref && tag===26) { ref.strans=g.getUint16(v); if (ref.strans) ref.transformed=true; }
      if (ref && tag===27) { ref.mag=gdsReal8(g,v); ref.magExact=gdsReal8ExactInt(g,v); ref.transformed=true; }
      if (ref && tag===28) { ref.angle=gdsReal8(g,v); ref.angleExact=gdsReal8ExactInt(g,v); ref.transformed=true; }
      if (!ref && tag===16) for (let j=v;j<a+len;j+=8) {
        const x=g.getInt32(j),y=g.getInt32(j+4);
        // Keep local extents indexed by sealed ordinal even when the
        // transaction contains only device-space coverage planes.
        element??={ld:ldKey,kind};
        extendPoint(element,x,y);
        extendPoint(s,x,y);
        if (pageBounds && page<pages) {
          const pb=pageBounds[page];
          if (!pb) pageBounds[page]=[x,y,x,y];
          else {
            if (x<pb[0]) pb[0]=x; if (x>pb[2]) pb[2]=x;
            if (y<pb[1]) pb[1]=y; if (y>pb[3]) pb[3]=y;
          }
        }
      }
      if (ref && tag===16) {
        const xy=j=>g.getInt32(v+4*j);
        const ox=xy(0),oy=xy(1);
        ref.origin=[ox,oy];
        ref.m=refMatrix(ref.strans,ref.mag,ref.angle,ox,oy,ref.angleExact);
        if (ref.cols) {
          const cx=xy(2),cy=xy(3),rx=xy(4),ry=xy(5);
          ref.arefPoints=[[ox,oy],[cx,cy],[rx,ry]];
          ref.dc=[(cx-ox)/ref.cols,(cy-oy)/ref.cols];
          ref.dr=[(rx-ox)/ref.rows,(ry-oy)/ref.rows];
        }
      }
      if (tag===17) {
        if (ref) {
          ref.unsupportedBitmap=!isD4BitmapRef(ref);
          s.refs.push(ref);
        }
        if (element) s.elements[ordinal]=element;
        element=null;ldKey=null;ref=null;
        const r=s.ranges[page];
        if (r) { r[0]=Math.min(r[0],ordinal); r[1]=ordinal; }
        ordinal++;
      }
      a+=len;
    }
    if (pageBounds) s.pageBounds=pageBounds.map((b,idx)=>pageUncullable[idx]?null:b);
  }
  const count=u(p); p+=4;
  for (let i=0;i<count;i++,p+=8) {
    const b=blocks[u(p+4)],s=structs[u(p)];
    if (s) {
      s.origins=record.subarray(b.start,b.start+b.length);
      const meta=decodeOriginsMeta(s.origins);
      if (meta.pinRanges.length) s.pinRanges=meta.pinRanges;
      if (meta.hasExternal) s._hasExternalOrigin=true;
    }
  }
  for (const s of structs) if (s) for (const r of s.refs) r.s=names.get(r.key);
  // GDS names may be merged across different logical generations (e.g.
  // two UNITs with different arguments). Use the identity map for joins.
  const ids=new Map(),identity=blocks.find(b=>b.kind===10);
  if (identity && u(identity.start)===1) {
    let at=identity.start+36;
    function read() {
      let v=0n;
      for (let i=0n;i<70n;i+=7n) {
        const b=d.getUint8(at++);
        v|=BigInt(b&127)<<i;
        if (b<128) return v;
      }
      throw Error('Invalid identity');
    }
    for (let n=read();n>0n;n--) {
      const tag=d.getUint8(at++),id=read(),node=Number(read());
      read();read();
      if (!tag) ids.set('gen:'+id,node);
    }
  }
  for (const g of evidence?.generations ?? []) {
    const s=structs[ids.get(g.gen_id)];
    if (!s?.refs.length) continue;
    const placements=g.placements.filter(p=>['SREF','AREF'].includes(p.kind));
    if (placements.length!==s.refs.length) continue;
    placements.forEach((p,i)=>{
      const node=ids.get(p.target_gen_id);
      const ref=s.refs[i];
      if (structs[node]?.name===structs[ref.s]?.name) ref.s=node;
      // Logical sequence and flattened copy are distinct from the physical
      // GDS ordinal. Source routing checks both against the recorded edge.
      ref.place_seq=p.place_seq;
      ref.flatten_copy=p.flatten_copy;
    });
  }
  for (const s of structs) if (s) s.ownBbox=s.bbox?s.bbox.slice():null;
  for (const s of structs) if (s) hasAbsSubtree(structs,s.node);
  function bounds(s) {
    if (!s || s.ready || s.hasAbs) return;
    s.ready=true;
    for (const r of s.refs) {
      const child=structs[r.s];
      bounds(child);
      if (child?.bbox) extendBox(s,r.cols?arrayBox(r,child.bbox):xbox(r.m,child.bbox));
    }
  }
  structs.forEach(bounds);
  const absMemo=new Map();
  for (const s of structs) if (s?.hasAbs) s.bbox=worldBox(structs,s.node,IDENT,absMemo);
  for (const s of structs) if (s?.bbox) s.anchor=s.bbox.slice(0,2);
  const roots=manifest.logical_roots.map(r=>ids.get(r.gen_id)??names.get(logical(r.final_strname)));
  if (!roots.length || roots.includes(undefined)) throw Error('Missing submission root');
  const standaloneGds=!evidence?.generations?.length || roots.every(r=>structs[r]?._hasExternalOrigin);
  for (const s of structs) if (s) {
    if (!standaloneGds && s._hasExternalOrigin) s.external=true;
    delete s._hasExternalOrigin;
  }
  return {structs,roots,layers:Array.from(pairs.values(),ld=>({ld})).sort(({ld:a},{ld:b})=>a[0]-b[0]||a[1]-b[1]),tiles:[]};
}

// Auto routes deferred placements to coverage. Forced vectors need the
// placement lists too, bounded by the renderer's existing instance budget.
// Keep them private to the vector frame so switching back releases them.
export async function vectorPlacements(scene, active, previous, read) {
  const pairs = new Set(active.map(li => String(scene.layers[li].ld)));
  const loaded = new Map(previous);
  let left = MAX_INST;
  for (const refs of loaded.values()) left -= refs.length;
  for (const s of scene.inventoryStructs) {
    if (!s?.refsOnDisk || loaded.has(s.node) ||
        (s.diskLayers && !Array.from(s.diskLayers).some(ld => pairs.has(ld)))) continue;
    if (s.refCount > left) return null;
    const refs = [];
    while (refs.length < s.refCount) {
      const page = await read(s.node, refs.length);
      if (!page) return null;
      const batch = inventoryRefs(s.node, page.refs, page.srefs);
      if (!batch.length) return null;
      refs.push(...batch);
    }
    loaded.set(s.node, refs);
    left -= refs.length;
  }
  return loaded;
}

export function assemble(scene,sets,previous=null,uniquePages=false) {
  // Subset fetches only fill missing slots. Share compiled vector coordinates
  // and text from the predecessor instead of retaining raw vector packets.
  const layout=previous?.vectorLayout?.slice() ?? [];
  scene.tileLayers=[];
  if (previous?.hasVectorContent) {
    scene.structs=previous.structs.map(s=>s && ({...s,layers:s.layers.slice(),texts:s.texts.slice(),
      vectorPages:new Map(s.vectorPages),_byLayer:null}));
  }
  sets.forEach(({begin,blocks},l)=>{
    if (begin?.target==='tiles' || blocks[0]?.family) scene.tileLayers[l]=blocks;
    const grouped=new Map(), seen=new Set(), pagesByStruct=new Map();
    const ldKey=String(scene.layers[l]?.ld ?? '');
    for (const b of blocks) {
      if (b.family) { scene.tiles.push({l,b}); continue; }
      const s=scene.structs[b.node], range=s?.ranges[b.page];
      if (!range) throw Error('Unknown display page');
      if (!grouped.has(s)) {
        grouped.set(s,{l});
        pagesByStruct.set(s,new Set());
      }
      pagesByStruct.get(s).add(b.page);
      const layer=grouped.get(s);
      const type=['rect','tri','edge','text'][b.kind];
      const coords=type+'sArr',ids=type+'ElArr';
      layer[coords]??=[]; layer[ids]??=[];
      const stride=b.stride, xy=b.xy, outCoords=layer[coords], outIds=layer[ids], ordinals=b.ordinals;
      for (let i=0;i<ordinals.length;i++) {
        const id=ordinals[i];
        if (BigInt(id)<range[0] || BigInt(id)>range[1]) throw Error('Invalid page ordinal');
        const base=i*stride;
        // Whole-scope jobs emit each local page once. Only occurrence-based
        // packets need a potentially large set of per-primitive string keys.
        if (!uniquePages) {
          let key=b.node+','+b.page+','+b.kind+','+id;
          for (let k=0;k<stride;k++) key+=','+xy[base+k];
          if (seen.has(key)) continue;
          seen.add(key);
        }
        if (b.kind===3) {
          const attr=b.textAttrs?.[i]??null;
          s.texts.push(attr ? [l,xy[base],xy[base+1],utf8.decode(b.labels[i]),id,attr] : [l,xy[base],xy[base+1],utf8.decode(b.labels[i]),id]);
        } else {
          for (let k=0;k<stride;k++) outCoords.push(xy[base+k]);
          outIds.push(id);
        }
      }
    }
    for (const [s,layer] of grouped) {
      for (const k of ['rectsArr','trisArr','edgesArr']) if (layer[k]) layer[k]=Float64Array.from(layer[k]);
      s._byLayer=null;
      s.layers.push(layer);
      const deliveredSet=pagesByStruct.get(s);
      if (ldKey) {
        s.vectorPages??=new Map();
        const prev=s.vectorPages.get(ldKey);
        if (prev) for (const pg of deliveredSet) prev.add(pg);
        else s.vectorPages.set(ldKey,new Set(deliveredSet));
      }
      const deliveredPages=[...deliveredSet].sort((a,b)=>a-b);
      layout.push([s.node,s.segment,s.anchor,l,scene.layers[l].ld,deliveredPages,layer.rectElArr?.length,layer.triElArr?.length,layer.edgeElArr?.length]);
    }
  });
  // GPU buffers contain only local geometry. A coverage-only edit can reuse placements.
  scene.vectorLayout=layout;
  scene.vectorLayers=[...new Set(layout.map(row=>row[3]))];
  scene.hasVectorContent=layout.length>0;
  scene.geometryKey=layout.length ? JSON.stringify(layout) : null;
  return scene;
}
