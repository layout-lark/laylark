import {test} from 'node:test';
import assert from 'node:assert/strict';
import {Surface,Completion,splitRing,snapshot,cacheSurround,dimensions,surfaceBudget} from '../ui/render/rgba.js';
import {bitmapPlacement} from '../ui/render/queries.js';
import {Desktop} from '../ui/shells/desktop.js';
import {defaultPerformanceSettings,sanitizePerformanceSettings} from '../ui/render/cache-settings.js';
import {gestures} from '../ui/render/gestures.js';
import {exportPng} from '../ui/render/agent-api.js';

const view={cx:-41,cy:13,s:1,width:80,height:60,dpr:1};
const area=([x,y,r,t])=>(r-x)*(t-y);

test('fractional DPR, surface budget and downsampling retain the full center',()=>{
  for (const dpr of [1,1.25,1.5,2,4]) {
    const v={...view,width:3841,height:2161,dpr};
    const {w,h,cw,ch,scale}=dimensions(v,16384);
    assert.ok(w<=8192 && h<=8192 && 4*w*h<=surfaceBudget);
    assert.equal(cw,Math.floor(Math.round(v.width*dpr)*scale));
    assert.equal(ch,Math.floor(Math.round(v.height*dpr)*scale));
  }
});

test('ring pans preserve texels and clear only exposed strips, including wrap on both axes',()=>{
  const s=new Surface(view,8192,'x'), grid=s.request();
  const pos=(x,y)=>splitRing(s,[x,y,x+1,y+1])[0].slice(0,2);
  const before=pos(0,0);
  for (const [dx,dy] of [[3,-17],[-7,12],[8,19]]) {
    const old=s.bounds;
    const clears=s.move({...view,cx:view.cx+dx,cy:view.cy+dy});
    assert.ok(clears.length<=4);
    assert.deepEqual(s.request(),grid);
    assert.deepEqual(pos(0,0),before);
    const [x,y,r,t]=s.bounds;
    for(let j=y;j<t;j+=3) for(let i=x;i<r;i+=3) {
      const [a,b]=pos(i,j);
      assert.equal(clears.some(([u,v,w,h])=>a>=u && a<u+w && b>=v && b<v+h),
        i<old[0]||i>=old[2]||j<old[1]||j>=old[3]);
    }
  }
  const chunks=splitRing(s,s.bounds);
  assert.equal(chunks.length,4);
  assert.equal(chunks.reduce((n,[,,w,h])=>n+w*h,0),s.w*s.h);
});

test('64-pixel completion survives three interrupted diagonal pans and resets on loss',()=>{
  const m=new Completion([0,0,133,130]);
  assert.equal(m.bits.byteLength,2);
  m.finish([0,0,64,64]);
  assert.equal(m.bits[0]&1,1);
  for (let i=1;i<=3;i++) {
    m.move([i,i,133+i,130+i]);
    m.finish([64,i,68,64]);
    assert.equal(m.missing().reduce((n,r)=>n+area(r),0),133*130-(68-i)*(64-i));
    assert.deepEqual(m.missing([i,i,68,64]),[]);
  }
  m.reset();
  assert.deepEqual(m.missing(),[m.rect]);
});

test('styles retain exact opacity but suppress channels of the wrong kind',()=>{
  const p={entry:0,layers:[0],text:{color:3},fill:4,frame:5,cross:6,width:1,opacity:0.723};
  const result=snapshot({layers:[{ld:[1,0]}]},{patterns:[],lines:[],passes:[{...p,shapes:true},{...p,texts:true}]},
    [true],12,0,[0,0,0]);
  assert.equal(result.passes[0].text,null);
  assert.equal(result.passes[0].opacity,0.723);
  assert.equal(result.passes[1].fill,null);
  assert.equal(result.passes[1].cross,null);
  assert.equal(result.passes[1].frame,null);
  assert.deepEqual(result.passes[1].text,[0,0,3]);
  assert.equal(defaultPerformanceSettings().precisionPx,254);
  assert.equal(sanitizePerformanceSettings({precisionPx:0,engineMode:'cached'}).precisionPx,1);
  assert.equal(sanitizePerformanceSettings({precisionPx:99,engineMode:'bad'}).engineMode,'auto');
});

test('raw RGBA ACKs follow consumption and require a matching terminal',async()=>{
  const events=[];
  const q={generation:'7:1',token:9,attempt:1,stage:'center',rectRelPx:[0,0,1,1]};
  const session=new Desktop(async (cmd,args)=>{
    if (cmd==='ack_rgba') events.push(args.sequence);
    if (cmd!=='render_rgba') return;
    const send=(kind,sequence,data=[],attempt=1)=>{
      const header=new TextEncoder().encode(JSON.stringify({...q,kind,sequence,attempt,codec:0,rect:q.rectRelPx}));
      const bytes=new Uint8Array(header.length+data.length+4);
      new DataView(bytes.buffer).setUint32(0,header.length,true);
      bytes.set(header,4);bytes.set(data,4+header.length);
      args.onPatch.onmessage(bytes.buffer);
    };
    send('preview_flush',1,[1,2,3,0]);
    send('preview_flush',2,[1,2,3,4],2);
    send('final',3,[1,2,3,42],1);
    send('final',4,[1,2,3,255],2);
    send('progress',5,[],2);
    if (!q.truncate) send('center_done',6,[],2);
    return {};
  },null,class {});
  await session.renderRgba(q,p=>events.push(p.data?.[3] ?? p.kind));
  assert.deepEqual(events,[0,1,'restart',4,2,3,255,4,'progress',5,6]);
  q.truncate=true;
  await assert.rejects(session.renderRgba(q,()=>{}),/terminal/);
});

test('explicit pause cancels surround synchronously, then resume only unfinished rows',async()=>{
  const done=new Completion([0,0,4,4]), calls=[];
  const started=Promise.withResolvers(),cancel=Promise.withResolvers(),finished=Promise.withResolvers();
  const session={cancelRender:token=>{calls.push(token);cancel.resolve();},
    async renderRgba(q,consume) {
      calls.push(q.rectRelPx);
      if (q.token===1) {
        consume({kind:'preview_flush',rect:q.rectRelPx});
        assert.ok(done.missing().length);
        consume({kind:'final',rect:[0,0,4,2]});
        started.resolve();
        await cancel.promise;
        return {cancelled:true};
      }
      consume({kind:'final',rect:q.rectRelPx});
      finished.resolve();
      return {degradedLayers:[]};
    }};
  let n=0;
  const stop=cacheSurround(session,{done},{},()=>++n,()=>{},assert.fail);
  await started.promise;
  const resume=session.pauseSurround();
  assert.equal(calls[1],1);
  resume();
  await finished.promise;
  assert.deepEqual(calls[2],[0,2,4,4]);
  assert.deepEqual(done.missing(),[]);
  stop();
});

test('rubber band leaves the main frame and background job alone until release',()=>{
  const canvas={clientWidth:100,clientHeight:100,focus(){},setPointerCapture(){}};
  let draws=0,changes=0;
  const r={toWorld:(x,y)=>[x,y],frame:()=>draws++,setRubber(){}};
  gestures(canvas,r,{cursor(){},changing:()=>changes++,schedule(){}});
  const e={offsetX:1,offsetY:2,button:2,pointerId:1,preventDefault(){}};
  canvas.onpointerdown(e);
  e.offsetX=50;e.offsetY=40;
  canvas.onpointermove(e);
  assert.deepEqual([changes,draws],[0,0]);
  canvas.onpointerup(e);
  assert.equal(draws,1);
});

test('PNG rejects an incomplete or cancelled RGBA center before touching the framebuffer',async()=>{
  for (const s of [{centerDone:false},{centerDone:true,incomplete:true}]) {
    const scene={...s,rgbaMode:true};
    await assert.rejects(exportPng({scene,cv:{}},async()=>scene,{}),/RGBA/);
  }
});

test('a disk-backed selection resolves only its own placement and retains a world-space box',async()=>{
  const scene={structs:[{refs:[],refsOnDisk:true,refCount:1024},{}]};
  const hit={path:[{owner:0,child:1,element:'46'}]};
  let calls=0;
  const selection={si:1};
  await bitmapPlacement(scene,hit,selection,{dimensions:{min:[1,2],max:[3,4]}},async (_,offset)=>{
    calls++;
    return {srefs:[offset*2,1,0,offset,0]};
  });
  assert.ok(calls<=11);
  assert.deepEqual(selection.wb,[24,2,26,4]);
});

test('out-of-order terminal bands leave only four surround rectangles',()=>{
  const done=new Completion([0,0,384,768]);
  for (const y of [256,448,384,320]) done.finish([128,y,256,y+64]);
  assert.equal(done.missing().length,4);
  assert.deepEqual(done.missing([128,256,256,512]),[]);
});

test('neighbor rectangles precede corners and survive interrupted prefetch',async()=>{
  const {nextSurround}=await import('../ui/render/rgba.js');
  const s=new Surface(view,8192,'c');
  s.done.finish(s.center);
  const [x,y,r,t]=s.center;
  for (let i=0;i<8;i++) {
    const rect=nextSurround(s), [a,b,c,d]=rect;
    assert.ok(c-a<=s.cw && d-b<=s.ch);
    assert.equal((a<r && c>x)||(b<t && d>y),i<4);
    if (!i) {
      s.done.finish([a,b,c,b+4]);
      assert.deepEqual(nextSurround(s),[a,b+4,c,d]);
    }
    s.done.finish(rect);
  }
  assert.equal(nextSurround(s),undefined);
});

test('precision migration and exact bitmap contours',async()=>{
  const {bitmapOutline}=await import('../ui/render/inspector.js');
  const {traceSelection}=await import('../ui/render/renderer.js');
  for (const px of [0,2,1,8,254,64,255])
    assert.equal(sanitizePerformanceSettings({precisionPx:px}).precisionPx,({0:1,2:1,8:16,255:64})[px]??px);
  const box=bitmapOutline({kind:'rectangle',points:[[2,3],[7,9]]});
  assert.deepEqual(box.outline,[[2,3],[7,3],[7,9],[2,9]]);
  const commands=[];
  const ctx=new Proxy({}, {get:(_,method)=>(...args)=>commands.push([method,...args])});
  traceSelection(ctx,box.outline,false,null,1);
  assert.equal(commands.filter(c=>c[0]==='lineTo').length,3);
  assert.equal(commands.at(-2)[0],'closePath');
  const raw={kind:'raw',rawKind:'path',points:[[0,0],[10,0],[10,12]],width:4,pathtype:4,start:3,end:5};
  assert.equal(bitmapOutline(raw).openPath,true);
  for(const rawKind of ['sref','aref']) assert.deepEqual(bitmapOutline({...raw,rawKind}),{});
  commands.length=0;
  traceSelection(ctx,raw.points,true,raw,1);
  assert.deepEqual(commands[1],['moveTo',-3,2]);
  assert.deepEqual(commands[3],['lineTo',8,17]);
  traceSelection(ctx,raw.points,true,{...raw,pathtype:1},1);
  assert.equal(commands.filter(c=>c[0]==='arc').length,2);
});

test('desktop query tickets run in order while a render is blocked, HTTP stays serialized',async()=>{
  const {createScheduler}=await import('../ui/render/queries.js');
  for(const desktop of [true,false]) {
    const scheduler=createScheduler(desktop?()=>true:null);
    const gate=Promise.withResolvers(), calls=[];
    const draw=scheduler.step(2,async()=>{calls.push('draw');await gate.promise;calls.push('done');});
    const jobs=['pick','exact','node_refs','source'].map(name=>scheduler.step(1,async()=>{
      calls.push(name);
      await Promise.resolve();
    }));
    await new Promise(resolve=>setImmediate(resolve));
    assert.deepEqual(calls,desktop?['draw','pick','exact','node_refs','source']:['draw']);
    gate.resolve();
    await Promise.all([draw,...jobs]);
    assert.equal(calls.length,6);
  }
});

test('constrained profiles reserve less GPU memory and keep the OS ledger separate',async t=>{
  globalThis.document={documentElement:{lang:'en'}};
  t.after(()=>delete globalThis.document);
  const {resourceLimits,memoryRows}=await import('../ui/render/cache-settings.js');
  const small=resourceLimits(false,true,{getParameter:()=>2048},{deviceMemory:1,hardwareConcurrency:2});
  assert.ok(!small.surround && small.bytes<=32*1048576 && small.threshold<=25000);
  assert.equal(resourceLimits(true,false,null).bytes,512*1048576);
  const rows=memoryRows({pageCacheHits:3,pageCacheMisses:1,pageCacheRebuilds:2,processWorkingSetBytes:1024},{bytes:2048});
  assert.equal(rows[0][1],'1.0 KiB');
  assert.equal(rows[5][1],'75.0% / 2');
});

test('Wasm clips a ten-million instance array before the page cap and folds the distant view',async()=>{
  const {planWasmPages}=await import('../ui/shells/wasm.js');
  const leaf={bbox:[0,0,5,5],refs:[],physical:new Map([[0,new Set(['1,0'])]])};
  const ref={s:1,cols:3162,rows:3162,origin:[0,0],dc:[10,0],dr:[0,10]};
  const scene={roots:[0],structs:[{refs:[ref],physical:new Map()},leaf]};
  const info={roots:[0],nodes:[{node:1,pages:['p'],segment:'s'}]};
  const plan=(s,precisionPx)=>planWasmPages({layer:[1,0]},scene,info,true,
    {grid:{w:100,h:100,dpr:1,s,cx:10002,cy:10002},precisionPx});
  const zoom=plan(20,254);
  assert.equal(zoom.pages.length,1);
  assert.deepEqual(zoom.pages[0].offset,['10000','10000']);
  assert.equal(plan(.01,254).summaries.length,1);
  assert.equal(plan(1,254).summaries.length,121);
  assert.equal(plan(1,16).pages.length,0);
  assert.equal(plan(1,1).pages.length,121);
  assert.equal(plan(20,64).pages.length,1);
});

test('zoomed Auto keeps all vector pages resident only when unique and visible counts fit',async()=>{
  const {fitsZoomedVectors}=await import('../ui/render/scope-mode.js');
  const scene={layers:[{ld:[1,0]}],structs:[
    {node:0,bbox:[0,0,10000,10000],refs:[{s:1,cols:1000,rows:1000,m:[1,0,0,1,0,0],dc:[10,0],dr:[0,10]}]},
    {node:1,bbox:[0,0,2,2],refs:[],layerElements:[[0,3]]}
  ]};
  const fits=(n,limit)=>fitsZoomedVectors(scene,[0],[0,0,n,n],()=>true,limit);
  assert.equal(fits(15,20),true);
  assert.equal(fits(15,2),false);
  assert.equal(fits(100,20),false);
  assert.equal(fits(10000,20000),false);
});

test('precision labels omit numeric thresholds in both languages',async t=>{
  const {precisionChoices}=await import('../ui/render/cache-settings.js');
  globalThis.document={documentElement:{lang:'zh'}};
  t.after(()=>delete globalThis.document);
  assert.deepEqual(precisionChoices(),[[1,'精确'],[254,'高清'],[16,'简略'],[64,'极简']]);
  document.documentElement.lang='en';
  assert.deepEqual(precisionChoices().map(([,label])=>label),['Fine','HD','Light','Minimal']);
});

test('blink clock only runs for visible vector colors', async () => {
  const {Renderer}=await import('../ui/render/renderer.js');
  const r=Object.create(Renderer.prototype);
  Object.assign(r,{scene:{},tick:0,entryVis:[false],frame(){},reconcile(){},
    res:{entries:[{}],layers:[{}],passes:[{entry:0,layers:[0],shapes:true,blink:{fill:true}}]}});
  try {
    r.blinkClock();
    assert.equal(r.blinkTimer,null);
    r.setEntryVisible(0,true);
    assert.ok(r.blinkTimer);
    r.setEntryVisible(0,false);
    assert.equal(r.blinkTimer,null);
    r.scene.rgbaMode=true;
    r.setEntryVisible(0,true);
    assert.equal(r.blinkTimer,null);
    // Incremental setScene after in-place rgbaMode fallback restarts blinkClock unconditionally.
    r.scene.rgbaMode=false;
    r.release=()=>{}; r.load=()=>{};
    r.setScene(r.scene,true,{incremental:true});
    assert.ok(r.blinkTimer);
  } finally { clearInterval(r.blinkTimer); }
});
