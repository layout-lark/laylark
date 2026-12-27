// Keep the runtime (including its nested worker) under a disposable owner.
// WorkerRuntime.close queues behind evaluation, so cannot enforce a deadline.
import {createWorkerRuntime} from '/packages/runtime/index.js';
let runtime;
const ownedTransfer=view=>view && view.buffer instanceof ArrayBuffer &&
  view.byteOffset===0 && view.byteLength===view.buffer.byteLength ? [view.buffer] : [];
self.onmessage=async ({data})=>{
  if (data && data.cancelRgba!==undefined) {
    try { runtime?.cancelRgba?.(data.cancelRgba); } catch {}
    return;
  }
  const {id,method,args}=data;
  try {
    if (method==='start') {
      const r=await fetch('/assets/laylark_wasm.wasm',{mode:'same-origin',redirect:'error',credentials:'omit'});
      if (!r.ok) throw Error('Missing local Wasm artifact');
      runtime=await createWorkerRuntime(await r.arrayBuffer());
      self.postMessage({
        id,
        value:{
          capabilities:{
            rgbaStream:typeof runtime.renderRgba==='function',
            viewportTexts:typeof runtime.viewportTexts==='function'
          }
        }
      });
    } else if (method==='renderRgba') {
      if (typeof runtime.renderRgba!=='function') {
        throw Object.assign(Error('RGBA stream unsupported'),{code:'RGBA_UNSUPPORTED'});
      }
      const value=await runtime.renderRgba(args[0],patch=>{
        self.postMessage({id,patch},ownedTransfer(patch?.data));
      });
      self.postMessage({id,value});
    } else {
      if (typeof runtime[method]!=='function') {
        throw Object.assign(Error(`Runtime method '${method}' unsupported`),{code:'UNSUPPORTED'});
      }
      const value=await runtime[method](...args);
      self.postMessage({id,value},ownedTransfer(value?.binary??value));
    }
  } catch (e) {
    self.postMessage({id,error:{message:e?.message ?? String(e),code:e?.code,diagnostic:e?.diagnostic}});
  }
};
