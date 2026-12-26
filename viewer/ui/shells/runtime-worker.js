// Keep the runtime (including its nested worker) under a disposable owner.
// WorkerRuntime.close queues behind evaluation, so cannot enforce a deadline.
import {createWorkerRuntime} from '/packages/runtime/index.js';
let runtime;
self.onmessage=async ({data:{id,method,args}})=>{
  try {
    if (method==='start') {
      const r=await fetch('/assets/laylark_wasm.wasm',{mode:'same-origin',redirect:'error',credentials:'omit'});
      if (!r.ok) throw Error('Missing local Wasm artifact');
      runtime=await createWorkerRuntime(await r.arrayBuffer());
      self.postMessage({id});
    } else {
      const value=await runtime[method](...args);
      const buffer=(value?.binary??value)?.buffer;
      self.postMessage({id,value},buffer instanceof ArrayBuffer?[buffer]:[]);
    }
  } catch (e) {
    self.postMessage({id,error:{message:e.message,code:e.code,diagnostic:e.diagnostic}});
  }
};
