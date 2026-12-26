// Unkeyed BLAKE3-256 for I-06 DefaultProvenance block addresses.
// The server independently checks both addresses before replay.
const IV=[0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
const perm=[2,6,3,10,7,0,4,13,1,11,12,5,9,14,15,8];
const rotate=(x,n)=>x>>>n|x<<(32-n);
function compress(cv,m,counter,len,flags) {
  const v=Uint32Array.from([...cv,...IV.slice(0,4),counter,0,len,flags]);
  function mix(a,b,c,d,x,y) {
    v[a]+=v[b]+x; v[d]=rotate(v[d]^v[a],16);
    v[c]+=v[d]; v[b]=rotate(v[b]^v[c],12);
    v[a]+=v[b]+y; v[d]=rotate(v[d]^v[a],8);
    v[c]+=v[d]; v[b]=rotate(v[b]^v[c],7);
  }
  for (let round=0;round<7;round++) {
    for (let i=0;i<4;i++) mix(i,i+4,i+8,i+12,m[2*i],m[2*i+1]);
    for (let i=0;i<4;i++) mix(i,4+(i+1)%4,8+(i+2)%4,12+(i+3)%4,m[8+2*i],m[9+2*i]);
    m=perm.map(i=>m[i]);
  }
  return Array.from(v.slice(0,8),(x,i)=>x^v[i+8]);
}

export function digest(bytes) {
  function tree(start,end,root) {
    if (end-start>1024) {
      const mid=start+2**Math.floor(Math.log2(end-start-1));
      return compress(IV,[...tree(start,mid,0),...tree(mid,end,0)],0,64,4|root);
    }
    let cv=IV;
    for (let a=start;;a+=64) {
      const m=new Uint32Array(16),len=Math.min(64,end-a),last=a+len===end;
      for (let i=0;i<len;i++) m[i>>2]|=bytes[a+i]<<(8*(i%4));
      cv=compress(cv,m,start/1024,len,(a===start?1:0)|(last?2|root:0));
      if (last) return cv;
    }
  }
  return tree(0,bytes.length,8).map(x=>[0,8,16,24].map(n=>
    ((x>>>n)&255).toString(16).padStart(2,'0')).join('')).join('');
}
