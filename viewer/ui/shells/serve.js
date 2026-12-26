import {Session, electrical, viewport, checkReport} from './session.js';
import {records} from '../render/lldb.js';

export function consumeLaunch(location,history) {
  const token=location.hash.slice(1);
  if (token) history.replaceState(null,'',location.pathname+location.search);
  if (!/^[a-f0-9]{64}$/.test(token)) throw Error('Reopen from laylark view');
  return token;
}

export class Serve extends Session {
  #key;
  constructor(send=(...args)=>fetch(...args)) { super(); this.send=send; }
  async post(path,body,key=this.#key) {
    const r=await this.send('/'+path,{method:'POST',headers:{Authorization:'Bearer '+key},
      credentials:'omit',cache:'no-store',redirect:'error',body:JSON.stringify(body)});
    if (!r.ok) {
      let payload = null;
      try { payload = typeof r.json === 'function' ? await r.json() : null; } catch {}
      throw Object.assign(Error(path + ' · HTTP ' + r.status), {
        status: r.status,
        payload,
        error: typeof payload?.error === 'string' ? payload.error : null,
        diagnostics: Array.isArray(payload?.diagnostics) ? payload.diagnostics : null
      });
    }
    if (['record','gds','replay_interval'].includes(path) ||
      r.headers.get('content-type')?.startsWith('application/octet-stream'))
      return new Uint8Array(await r.arrayBuffer());
    if (path==='check') return checkReport(await r.text());
    return r.json();
  }
  async start(token) {
    this.#key=(await this.post('exchange',undefined,token)).key;
    const opened=await this.control({op:'open',request:this.next(),lldb_version:1,
      vectors:15,planes:511,filter_groups:false,electrical,viewport:viewport()});
    this.planes=opened.planes & 511;
    this.update(opened);
  }
  control(c) { return this.post('control',c); }
  async view(v) {
    const request=this.next(),r=await this.control({...v,request});
    if (r.request!==request || BigInt(r.view)!==BigInt(this.stamp.view)+1n) throw Error('Stale view reply');
    this.update(r);
  }
  async render(begin) {
    const b=await this.control(begin);
    return b instanceof Uint8Array ? records(b) : b;
  }
  check(root,level) {
    // Native accepts a JSON u64. Never round a depth through Number.
    const value=level?.depth!==undefined ? JSON.rawJSON(level.depth) : level;
    return this.post('check',{root,level:value});
  }
  async nodeRefs(node,offset,limit,{generation:revision}) {
    const recording = this.recordingId;
    const page = await this.post('node_refs',{node,offset,limit,revision});
    if (recording !== this.recordingId) throw Error('Recording changed during reference load');
    return page;
  }
  status() { return this.post('status'); }
  file({root,file}) { return this.post('file',{root,file}); }
  save(base,text) { return this.post('save',{base,text}); }
  entry(entry_name) { return this.post('entry',{entry_name}); }
  replay(i) { return this.post('replay_interval',{...i,node:String(i.node)}); }
  async shutdown() { await this.post('shutdown'); this.#key=undefined; }
  async snapshot() {
    const status=await this.status(), result={status};
    if (status.invalidation) this.update({...status.invalidation,view:this.stamp.view});
    for (const k of ['load','manifest','report','evidence']) result[k]=await this.post(k);
    if (result.load?.has_inventory) {
      result.inventory=await this.post('inventory');
    } else {
      for (const k of ['record','gds']) result[k]=await this.post(k);
    }
    if ((await this.status()).generation!==status.generation) throw Error('Recording changed during load');
    return result;
  }
}
