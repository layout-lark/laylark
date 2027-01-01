// Single-layer disposable Module Worker owning the WebAssembly runtime directly.
// Avoids nested Module Workers (which hang or fail on mobile browsers/WebViews)
// and avoids cloning the multi-MiB Wasm binary across a second worker hop.
import {createRuntime,RuntimeError} from '/packages/runtime/index.js';

let runtime;
let queue=Promise.resolve();
const cancelledTokens=new Set();

const nowMs=()=>typeof performance!=='undefined' ? performance.now() : Date.now();
const ownedTransfer=view=>view && view.buffer instanceof ArrayBuffer && view.byteLength>0 &&
  view.byteOffset===0 && view.byteLength===view.buffer.byteLength ? [view.buffer] : [];

async function loadWasmModule(url) {
  let r;
  try {
    r=await fetch(url,{mode:'same-origin',redirect:'error',credentials:'omit'});
  } catch (e) {
    throw Object.assign(Error(`Failed to fetch Wasm artifact: ${e?.message ?? String(e)}`),{code:'WASM_LOAD'});
  }
  if (!r.ok) {
    throw Object.assign(Error(`Missing local Wasm artifact (HTTP ${r.status})`),{code:'WASM_LOAD'});
  }
  const ct=(r.headers?.get?.('content-type') ?? '').toLowerCase();
  if (typeof WebAssembly.compileStreaming==='function' && ct.includes('application/wasm')) {
    const fallback=typeof r.clone==='function' ? r.clone() : null;
    try {
      const mod=await WebAssembly.compileStreaming(r);
      fallback?.body?.cancel?.().catch?.(()=>{});
      return mod;
    } catch {
      if (fallback) return WebAssembly.compile(await fallback.arrayBuffer());
    }
  }
  return WebAssembly.compile(await r.arrayBuffer());
}

async function streamRenderRgba(id,request) {
  if (typeof runtime?.renderRgba!=='function' || typeof runtime?.request!=='function') {
    throw Object.assign(Error('RGBA stream unsupported'),{code:'RGBA_UNSUPPORTED'});
  }
  const token=request?.token;
  const t0=nowMs();
  if (cancelledTokens.delete(token)) {
    return {
      cancelled:true,
      unsupported:false,
      degradedLayers:[],
      activeEngine:'direct',
      maskCacheBytes:0,
      foldedCount:0,
      elapsedMs:0
    };
  }
  let inFlight=false;
  try {
    let r=runtime.request({...request,op:'render_rgba'});
    for (;;) {
      const c=r.control;
      if (c.op==='rgba_done') {
        inFlight=false;
        cancelledTokens.delete(token);
        const summary=c.summary ?? {};
        return {...summary,elapsedMs:Math.max(0,Math.round(nowMs()-t0))};
      }
      if (c.op!=='rgba_patch') {
        throw new RuntimeError(3,`Unexpected RGBA reply ${c.op}`);
      }
      inFlight=true;
      const data=r.binary;
      const patch={
        kind:c.kind,
        rect:c.rect,
        progressDone:c.progressDone,
        progressTotal:c.progressTotal,
        attempt:c.attempt,
        codec:c.codec ?? 0,
        data
      };
      self.postMessage({id,patch},ownedTransfer(data));
      // Yield one macrotask tick so out-of-band { cancelRgba: token } messages arrive mid-frame.
      await new Promise(resolve=>setTimeout(resolve,0));
      if (cancelledTokens.delete(token)) {
        r=runtime.request({op:'cancel_rgba',token});
      } else {
        r=runtime.poll();
      }
    }
  } catch (error) {
    cancelledTokens.delete(token);
    if (inFlight) {
      try { runtime.request({op:'cancel_rgba',token}); } catch {}
    }
    throw error;
  }
}

async function handle(data) {
  const {id,method,args}=data;
  try {
    if (method==='start') {
      const module=await loadWasmModule('/assets/laylark_wasm.wasm');
      runtime=await createRuntime(module);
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
      const value=await streamRenderRgba(id,args[0]);
      self.postMessage({id,value});
    } else {
      if (typeof runtime?.[method]!=='function') {
        throw Object.assign(Error(`Runtime method '${method}' unsupported`),{code:'UNSUPPORTED'});
      }
      const value=await runtime[method](...args);
      self.postMessage({id,value},ownedTransfer(value?.binary??value));
    }
  } catch (e) {
    self.postMessage({id,error:{message:e?.message ?? String(e),code:e?.code,diagnostic:e?.diagnostic}});
  }
}

self.onmessage=({data})=>{
  if (data && data.cancelRgba!==undefined) {
    if (data.cancelRgba!==null) {
      cancelledTokens.add(data.cancelRgba);
      if (cancelledTokens.size>256) {
        cancelledTokens.delete(cancelledTokens.values().next().value);
      }
    }
    return;
  }
  queue=queue.then(()=>handle(data));
};
