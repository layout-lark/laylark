import {publish} from '../render/lldb.js';

// Keep large E.4.2 integer tokens lossless, including the echoed u64 depth.
export function checkReport(text) {
  return JSON.parse(text,(_,value,context)=>{
    if (typeof value==='number' && Number.isInteger(value) && !Number.isSafeInteger(value)) {
      if (!context?.source) throw Error('Browser cannot preserve this report integer');
      return context.source;
    }
    return value;
  });
}

export const electrical={connectivity:false,assertions:false,check_full:false};
export function viewport(width=1024,height=768,cx=0,cy=0,scale=1,dpr=1) {
  const ratio=value=>{
    if (typeof value==='bigint') return {num:String(value),den:1};
    const den=Math.min(1000000000,Math.max(1,Math.floor(Number.MAX_SAFE_INTEGER/Math.max(1,Math.abs(value)))));
    return {num:String(BigInt(Math.round(value*den))),den};
  };
  return {op:'view',device_box:['0','0',String(width),String(height)],credit:'67108864',
    grid:{center:[cx,cy].map(ratio),
      dbu_per_pixel:ratio(scale),dpr:ratio(dpr),offset:[0,0],cross_width:1,halo:false}};
}

export class Session {
  #id=0n;
  next() {
    if (this.#id===0xffffffffffffffffn) throw Error('Reopen session before counter wrap');
    return String(++this.#id);
  }
  update({revision,view}) {
    for (const v of [revision,view]) if (typeof v!=='string' || !/^[1-9]\d{0,19}$/.test(v) ||
      BigInt(v)>0xffffffffffffffffn) throw Error('Invalid session stamp');
    this.stamp={revision,view};
  }
  get recordingId() { return this.stamp?.revision; }
  ticket() { return {...this.stamp,request:this.next(),group:0}; }
  async query(op,args,current=()=>true) {
    const stamp=this.stamp, ticket=this.ticket();
    const r=await this.control({...args,...ticket,op});
    if (!current()) return;
    if (stamp!==this.stamp || r.op!=='reply' || Object.keys(ticket).some(k=>ticket[k]!==r[k]))
      throw Error('Stale query');
    if (r.reason==='reduce') this.onReduce?.();
    if (r.reason==='reduce' && args.limit>1)
      return this.query(op,{...args,limit:Math.floor(args.limit/2)},current);
    return r;
  }
  cancelRender() {}
  async display(layer,covered_box,inventory,bitmap=this.bitmap,opts=null) {
    const stamp=this.stamp;
    const step=bitmap && Number.isInteger(opts?.step) && opts.step>=1 ? opts.step : 1;
    for (let attempt=0;attempt<32;attempt++) {
      const key={...this.ticket(),op:'tx_begin',layer,covered_box,step,expected:null,
        ...(bitmap?{target:'tiles',plane_mask:this.planes??511}:{target:'vectors',kinds:15})};
      key.tx_id=key.request;
      const result=await this.render(key,inventory,bitmap,opts);
      if (this.stamp!==stamp) throw Error('Stale display');
      if (result.error==='RetryWithNewKey') continue;
      if (result.error==='Cancelled') throw Object.assign(Error('Cancelled'),{cancelled:true});
      if (result.error) throw Error(result.error);
      return publish(result,key,()=>stamp===this.stamp,this.planes,opts?.vectorBytesLeft?.());
    }
    throw Error('Display still pending');
  }
  async displayPage(layer,covered_box,node,page,opts=null) {
    const stamp=this.stamp;
    for (let attempt=0;attempt<32;attempt++) {
      const key={...this.ticket(),op:'tx_begin',layer,covered_box,step:1,expected:null,
        target:'page',node,page,kinds:15};
      key.tx_id=key.request;
      const result=await this.render(key,null,false,opts);
      if (this.stamp!==stamp) throw Error('Stale display');
      if (result.error==='RetryWithNewKey') continue;
      if (result.error==='Cancelled') throw Object.assign(Error('Cancelled'),{cancelled:true});
      if (result.error) throw Error(result.error);
      return publish(result,key,()=>stamp===this.stamp,this.planes,opts?.vectorBytesLeft?.());
    }
    throw Error('Display still pending');
  }
}
