// I-06 §7 and I-07 §3. Nothing escapes staging before a complete commit.
function check(valid) {
  if (!valid) throw Error('Invalid or stale LLDB transaction');
}
const utf8 = new TextDecoder('utf-8', {fatal:true});
const view = b => new DataView(b.buffer, b.byteOffset, b.length);
const same = (a,b) => JSON.stringify(a) === JSON.stringify(b);

export function decode(bytes, reserveVector = null) {
  const d = view(bytes), u = i => d.getUint32(i,true), i32 = i => d.getInt32(i,true);
  const short = i => d.getUint16(i,true), id = i => String(d.getBigUint64(i,true));
  check(u(0) === 0x42444c4c && u(4) === 1 && u(32) === bytes.length-56 && !bytes[39]);
  const [family,kind,encoding] = bytes.subarray(36);
  const block = {revision:id(8), view:id(16), layer:[short(24),short(26)], group:u(28), family, kind};
  let pos = 56;
  function variable() {
    let n=0;
    for (let i=0; i<5; i++) {
      const v=bytes[pos++];
      check(v !== undefined);
      n += (v&127)*128**i;
      if (v<128) {
        check(!i || v);
        return n;
      }
    }
    check(false);
  }
  if (!family) {
    const n=u(48), stride=[4,6,4,2][kind];
    check(n && !encoding && !u(52) && pos+n*(8+4*stride)<=bytes.length);
    reserveVector?.(n*(8+4*stride));
    const ordinals = Array.from({length:n}, (_,i)=>id(56+8*i));
    pos+=8*n;
    const xy = new Int32Array(n*stride);
    for (let i=0;i<xy.length;i++,pos+=4) xy[i]=i32(pos);
    if (!kind) for (let i=0;i<xy.length;i+=4) check(xy[i]<=xy[i+2] && xy[i+1]<=xy[i+3]);
    const labels=[];
    let textAttrs=null;
    if (kind===3) {
      for (let i=0;i<n;i++) {
        const len=variable();
        check(pos+len<=bytes.length);
        reserveVector?.(len);
        labels.push(bytes.slice(pos,pos+=len));
      }
      if (pos<bytes.length) {
        check(pos+4+n*20===bytes.length &&
          bytes[pos]===0x54 && bytes[pos+1]===0x58 && bytes[pos+2]===0x41 && bytes[pos+3]===0x31);
        pos+=4;
        reserveVector?.(n*20);
        textAttrs=Array.from({length:n},()=>{
          const flags=d.getUint16(pos,true);
          const presentation=d.getUint16(pos+2,true);
          const mag=d.getFloat64(pos+4,true);
          const angle=d.getFloat64(pos+12,true);
          pos+=20;
          if (!flags) return null;
          return {
            mag:(flags&1) ? mag : null,
            angle:(flags&2) ? angle : 0,
            presentation:(flags&4) ? presentation : null,
            reflect:(flags&8)!==0,
            absMag:(flags&16)!==0,
            absAngle:(flags&32)!==0
          };
        });
      }
    }
    check(pos===bytes.length);
    return {...block,node:u(40),page:u(44),ordinals,xy,labels,textAttrs,stride};
  }
  const x=i32(40),y=i32(44),w=short(48),h=short(50),step=u(52),n=w*h;
  const data=bytes.subarray(56),raw=Math.ceil(n/8);
  check(family===1 && kind<=8 && encoding<=2 && n && step && data.length<=raw);
  if (!encoding) check(!data.length);
  else if (encoding===1) check(data.length===raw && data.some(Boolean) &&
    (!(n%8) || data.at(-1) < 2**(n%8)));
  else {
    let end=0;
    while (pos<bytes.length) {
      const gap=variable(),length=variable();
      check((!end || gap) && length && end+gap+length<=n);
      end+=gap+length;
    }
    check(end);
  }
  // A retained tile must not keep the entire channel packet alive.
  const compact=data.buffer.byteLength>data.length*2 ? new Uint8Array(data) : data;
  return {...block,x,y,w,h,step,encoding,data:compact};
}

export function* records(bytes) {
  const d=view(bytes);
  let pos=0;
  function take(n) {
    const start=pos;
    pos+=Math.ceil(n/8)*8;
    check(pos<=bytes.length && !bytes.subarray(start+n,pos).some(Boolean));
    return bytes.subarray(start,start+n);
  }
  while (pos<bytes.length) {
    const a=d.getUint32(pos,true), b=d.getUint32(pos+4,true);
    pos+=8;
    check(a && a<=65536);
    yield {control:JSON.parse(utf8.decode(take(a))),binary:take(b)};
  }
}

export function publish(messages,key,current,planes=511,vectorBytesLeft=null) {
  // A single layer can exceed the remaining frame budget before onLayer sees it.
  const reserveVector = vectorBytesLeft == null ? null : bytes => {
    vectorBytesLeft -= bytes;
    if (vectorBytesLeft < 0)
      throw Object.assign(Error('Vector byte budget exceeded'), {code:'VECTOR_LIMIT', reason:'vector_bytes'});
  };
  let begin,report,done=false;
  for (const k of ['revision','view','request','tx_id'])
    check(typeof key[k]==='string' && /^[1-9]\d{0,19}$/.test(key[k]) && BigInt(key[k])<=0xffffffffffffffffn);
  const blocks=[], tiles=[];
  check(key.group===0 && key.layer.length===2 && key.layer.every(n=>Number.isInteger(n)&&n>=0&&n<=65535));
  check(key.covered_box.length===4 && key.covered_box.every(n=>typeof n==='string' &&
    /^(?:0|-?[1-9]\d{0,18})$/.test(n) && BigInt.asIntN(64,BigInt(n))===BigInt(n)));
  for (const {control:c,binary} of messages) {
    check(!done && ['revision','view','request','tx_id'].every(k=>c[k]===key[k]));
    if (c.op!=='frame') check(!binary?.length);
    if (c.op==='report' || c.op==='tx_begin') {
      check(!begin && c.group===0 && same(c.layer,key.layer) && same(c.covered_box,key.covered_box));
      check(c.retained_pages===undefined || (Array.isArray(c.retained_pages) && !c.retained_pages.length));
      check(Number.isInteger(c.step) && c.step>=1 && c.step<=0xffffffff);
      if (c.target==='vectors' || c.target==='page') check(c.step===1);
      if (key.target==='page') {
        check(c.target==='page' && c.node===key.node && c.page===key.page && c.kinds===15 && c.step===1 && c.plane_mask===undefined);
      } else {
        check(c.target!=='page');
      }
      if (c.op==='report') { check(!report && c.complete===true); report=c; continue; }
      if (report) check(report.step===c.step && report.target===c.target && report.plane_mask===c.plane_mask &&
        (c.target!=='page' || (report.node===c.node && report.page===c.page && report.kinds===c.kinds)));
      check(c.preview===undefined || typeof c.preview==='boolean');
      check(c.target==='vectors' ? c.kinds===15 && c.plane_mask===undefined :
        c.target==='page' ? key.target==='page' && c.kinds===15 && c.step===1 &&
          c.node===key.node && c.page===key.page && c.plane_mask===undefined :
        c.target==='tiles' && Number.isInteger(c.plane_mask) && c.plane_mask>=0 &&
        (c.plane_mask&63)===63 && c.plane_mask<=511 && (c.plane_mask & ~planes)===0);
      begin=c;
    } else if (c.op==='frame') {
      check(begin && c.sequence===String(blocks.length));
      const b=decode(binary,reserveVector);
      check(b.revision===key.revision && b.view===key.view && !b.group && same(b.layer,key.layer));
      if (b.family) {
        check(begin.target==='tiles' && (begin.plane_mask & (1<<b.kind)) && begin.step===b.step);
        const [x,y,X,Y]=begin.covered_box.map(BigInt);
        const right=b.x+b.w*b.step, top=b.y+b.h*b.step;
        check(b.x>=x && b.y>=y && right<=X && top<=Y);
        for (const t of tiles) check(t.kind!==b.kind || t.right<=b.x || t.top<=b.y || t.x>=right || t.y>=top);
        tiles.push({...b,right,top});
      } else check(begin.target==='vectors' || (begin.target==='page' && b.node===begin.node && b.page===begin.page));
      blocks.push(b);
    } else {
      check(begin && c.op==='tx_commit' && c.complete===true && c.count===String(blocks.length) &&
        (begin.expected===null || begin.expected===c.count));
      done=true;
    }
  }
  check(done && current());
  return {begin,blocks};
}
