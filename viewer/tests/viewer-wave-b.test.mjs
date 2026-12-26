import test from 'node:test';
import assert from 'node:assert/strict';
import {Desktop} from '../ui/shells/desktop.js';
import {tileProgress, createLayerFrameBuffer, createCoveragePreview, decodeLayerPacket, expandedGrid, containsGrid} from '../ui/render/progressive.js';
import {centerRegion, coversViewport, renderedRects, outerRegions, createIdleJob} from '../ui/render/residency.js';
import {coverageChunks, packChunk, spans, layerGroups} from '../ui/render/tiles.js';
import {CoveragePool, WebGLRenderer} from '../ui/render/webgl.js';
import {Renderer} from '../ui/render/renderer.js';

const all = () => true;
const noop = () => {};
const block = (step=1,w=1) => ({x:0,y:0,w,h:1,step,kind:0,encoding:0,family:1});
const tiles = blocks => ({begin:{target:'tiles',step:1},blocks});
const pool = limit => new CoveragePool({createTexture:()=>({}),deleteTexture:noop,activeTexture:noop,
  bindTexture:noop,texParameteri:noop,pixelStorei:noop,texImage2D:noop},limit);
const view = {width:1365,height:767,dpr:1,s:0.375,cx:5,cy:-7};

function makeScene(live=view,step=4) {
  const scene = {tileView:expandedGrid(live,step,null,null,true),tileLayers:[[]],
    layers:[{ld:[1,0]}],slots:[{status:'ready-empty'}],completeVectors:new Set(),frameKey:{}};
  scene.regions = new Map([['0,0',centerRegion(scene)]]);
  return scene;
}

function packet(words, ...parts) {
  const bytes = new Uint8Array(words.length*4+parts.reduce((n,p)=>n+p.length,0));
  const dv = new DataView(bytes.buffer);
  words.forEach((n,i)=>dv.setInt32(4*i,n,true));
  let at = words.length*4;
  for (const p of parts) { bytes.set(p,at); at+=p.length; }
  return bytes;
}

function record(obj) {
  const json = new TextEncoder().encode(JSON.stringify(obj));
  return packet([json.length,0],json,new Uint8Array((8-json.length%8)%8));
}

test('partial channel packets never settle Done, consume an index or replace final validation',async()=>{
  const stamp = {revision:'1',view:'1',request:'1',tx_id:'1'};
  const key = {...stamp,layer:[1,0],group:0,covered_box:['0','0','8','8'],step:4,target:'tiles',plane_mask:511};
  const ready = packet([0,0,4,1],record({...key,op:'tx_begin',expected:null}),
    record({...stamp,op:'tx_commit',count:'0',complete:true}));
  const bytes = packet([0x42444c4c,1,1,0,1,0,1,0,0,1,0,0,65537,1]);
  const first = packet([0,5,1,1,1,0,0,4,8],bytes,bytes);
  const empty = packet([0,5,4,1,2,0,0,8,8]);
  assert.deepEqual(decodeLayerPacket(empty).area,[0,0,8,8]);
  assert.equal(decodeLayerPacket(empty.slice(0,35)),null);
  assert.equal(decodeLayerPacket(packet([0,5,4,1,0,0,0,8,8])),null);
  const desktop = new Desktop(async (_,args)=>{
    assert.equal(args.streamTiles,true);
    args.onLayer.onmessage(packet([1,255,0,0]));
    args.onLayer.onmessage(first);
    args.onLayer.onmessage(empty);
    setTimeout(()=>args.onLayer.onmessage(ready),5);
  },noop,class {});
  const seen = [];
  await desktop.renderLayersParallel([{layerIndex:7,layer:key.layer,coveredBox:key.covered_box}],{
    renderToken:1,onTile:e=>seen.push([e.layerIndex,e.attempt,e.blocks.length]),
    onLayer:e=>seen.push([e.layerIndex,e.status,e.set.blocks.length])
  });
  assert.deepEqual(seen,[[7,1,2],[7,2,0],[7,'ready',0]]);
});

test('preview reuses immutable tile arrays, intersects visible layers, resets attempts and replaces on Ready',t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  let raf, last;
  const old = globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame = fn=>{ raf=fn; return 1; };
  t.after(()=>{globalThis.requestAnimationFrame=old;});
  const flush = ()=>{ t.mock.timers.tick(80); raf(); };
  const center=[0,0,8,8], left=[0,0,4,8], bottom=[0,0,8,4];
  const preview=createCoveragePreview({center,active:()=>[0,1],current:all,restore:noop,
    paint:(layers,groups,rects)=>{last={layers,groups,rects};}});
  assert.equal(preview.wantsTiles(),true);
  const initial=Object.freeze([block()]);
  preview.stagePartial(0,1,left,initial,1);
  flush();
  assert.deepEqual(last.rects,[]);
  preview.stagePartial(1,1,bottom,[],1);
  flush();
  assert.equal(last.groups[0][0],initial);
  assert.deepEqual(last.rects,[[0,0,4,4]]);
  const fallback=Object.freeze([block(4)]);
  preview.stagePartial(0,2,center,fallback,4);
  preview.stagePartial(0,1,left,initial,1);
  flush();
  assert.equal(last.groups[0][0],fallback);
  assert.deepEqual(last.rects,[bottom]);
  const complete=Object.freeze([]);
  preview.stage(0,tiles(complete));
  preview.stage(1,null);
  flush();
  assert.equal(last.layers[0],complete);
  assert.deepEqual(last.groups,[]);
  assert.deepEqual(last.rects,[center]);
  preview.close(true);
});

test('coarse and projectable backdrops reveal only completed tiles without mutating the old grid',t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  let raf, last;
  const old=globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame=fn=>{ raf=fn; return 1; };
  t.after(()=>{globalThis.requestAnimationFrame=old;});
  const flush=()=>{ t.mock.timers.tick(80); raf(); raf=null; };
  const center=[0,0,12,4], middle=[4,0,8,4], right=[8,0,12,4];
  for (const coarse of [true,false]) {
    last=null;
    const prior=Object.freeze([block(coarse?4:1)]);
    const backdrop=Object.freeze({coarse,tileLayers:Object.freeze([prior,[]]),tileView:{cx:coarse?0:4}});
    let released=0,restored=0;
    const preview=createCoveragePreview({base:coarse?backdrop:null,backdrop,center,
      active:()=>[0,1,2],current:all,restore:()=>restored++,release:()=>released++,
      paint:(layers,groups,rects,old)=>{last={layers,groups,rects,old};}});
    assert.ok(preview.wantsTiles());
    const partial=[block()];
    preview.stagePartial(0,1,middle,partial,1);
    preview.stage(2,{begin:{target:'vectors'},blocks:[]});
    flush();
    assert.equal(last,null);
    preview.stagePartial(1,1,middle,[],1);
    preview.stagePartial(0,1,right,[],1);
    flush();
    assert.deepEqual(last.rects,[middle]);
    assert.equal(last.old,backdrop);
    assert.equal(last.layers[0],undefined);
    assert.equal(last.groups[0][0],partial);
    preview.stagePartial(1,1,right,[],1);
    flush();
    assert.deepEqual(last.rects,[middle,right]);
    preview.stage(1,null);
    flush();
    assert.deepEqual(last.rects,[middle,right]);
    assert.equal(backdrop.tileLayers[0],prior);
    preview.close(coarse);
    preview.close();
    assert.equal(released,1);
    assert.equal(restored,coarse?0:1);
  }
});

test('software CSS preview exposes neutral margins and restores the stage',()=>{
  const parentElement={style:{background:'white'}};
  const r=Object.assign(Object.create(Renderer.prototype),{scene:{coverage:true},software:true,
    cv:{style:{},parentElement},view,drawOverlay:noop,clearOverlay:noop});
  const anchor={...view,W:100,H:100,coverage:true,renderedRects:[]};
  assert.ok(r.previewTransform(anchor));
  assert.equal(parentElement.style.background,'var(--canvas-unrendered)');
  r.finishInteraction();
  assert.equal(parentElement.style.background,'white');
  r.previewTransform({...anchor,coverage:false,renderedRects:null});
  assert.equal(parentElement.style.background,'white');
});

test('chunk identity and step isolation survive region additions and failed background uploads',()=>{
  assert.deepEqual(coverageChunks([block(),block(4)]).map(c=>c.step),[1,4]);
  const p=pool(4), scene=makeScene();
  const a=Object.freeze([block()]), b=Object.freeze([block()]);
  scene.tileLayers[0]=a;
  assert.ok(p.stage(tiles(a),1));
  p.commit(layerGroups(scene).flat());
  const chunks=p.chunks(a);
  chunks[0].visible=true;
  assert.ok(p.stage(tiles(b),2));
  scene.regions.set('0,1',{layerBlocks:[b]});
  p.commit(layerGroups(scene).flat());
  assert.equal(p.chunks(a),chunks);
  assert.equal(p.committed.size,2);
  assert.equal(p.stage(tiles([block(1,2)]),3),false);
  assert.ok(chunks[0].tex);
  assert.equal(p.bytes,2);
});

test('3x3 exact center, phase, residency and layer-dependent empty rectangles at fractional DPR',()=>{
  for (const [width,height] of [[1365,767],[1919,1079]]) for (const dpr of [1,1.25,1.5,2]) {
    for (const step of [1,4]) {
      const live={...view,width,height,dpr}, scene=makeScene(live,step), g=scene.tileView;
      const [x,y,r,t]=g.center;
      assert.equal(g.alignStep,4);
      for (const {rect} of outerRegions(g)) assert.ok(rect.every(n=>n%4===0));
      assert.equal(x+r,g.w);
      assert.equal(y+t,g.h);
      assert.ok(Math.abs((g.cx-live.cx)*2*g.s*dpr-(g.w-g.W)%2)<1e-6);
      assert.ok(Math.abs((g.cy-live.cy)*2*g.s*dpr-(g.h-g.H)%2)<1e-6);
      assert.deepEqual(renderedRects(scene,all),[g.center]);
      assert.ok(coversViewport(scene,live,3,all));
      const pan=(dx,dy)=>({...live,cx:live.cx+dx*width/live.s,cy:live.cy+dy*height/live.s});
      assert.ok(!containsGrid(g,pan(1,0)));
      assert.ok(!coversViewport(scene,pan(1,0),3,all));
      for (const {key,rect} of outerRegions(g)) {
        // TileKey.phase uses (min - deviceExtent/2) modulo step on both axes.
        assert.equal(Math.abs((rect[0]-x)%step)+Math.abs((rect[1]-y)%step),0);
        scene.regions.set(key,{rect,settled:new Set([0]),layerBlocks:[[]]});
      }
      for (const dx of [-1,0,1]) for (const dy of [-1,0,1])
        assert.ok(coversViewport(scene,pan(dx,dy),3,all));
      scene.regions.delete('1,1');
      assert.ok(!coversViewport(scene,pan(1,1),3,all));
      scene.layers.push({ld:[2,0]});
      assert.deepEqual(renderedRects(scene,all),[]);
      assert.equal(renderedRects(scene,li=>!li).length,8);
    }
  }
  assert.equal(renderedRects({},all),null);
});

function idleFixture(t,limit=100,outerLimit) {
  t.mock.timers.enable({apis:['setTimeout']});
  const scene=makeScene(), calls=[], cancels=[], renderer={pool:pool(limit)};
  let token=12;
  const session={cancelRender:n=>cancels.push(n),renderLayersParallel:(jobs,opts)=>
    new Promise(resolve=>calls.push({jobs,opts,resolve}))};
  const idle=createIdleJob({session,renderer,outerLimit,nextToken:()=>++token,eligible:all,shown:all});
  const finish=async (call,blocks=[])=>{
    call.opts.onLayer({layerIndex:0,status:'ready',set:tiles(blocks),step:1});
    call.resolve({cancelled:false});
    await Promise.resolve();
  };
  return {scene,calls,cancels,renderer,idle,finish};
}

test('idle work is sequential, cardinals first, with no foreground key change',async t=>{
  const {scene,calls,idle,finish}=idleFixture(t);
  const key=scene.frameKey;
  idle.schedule(scene);
  t.mock.timers.tick(374);
  assert.equal(calls.length,0);
  t.mock.timers.tick(1);
  for (let i=0;i<8;i++) {
    assert.equal(calls.length,i+1);
    assert.equal(calls[i].opts.renderToken,13+i);
    assert.deepEqual(calls[i].jobs[0].coveredBox,outerRegions(scene.tileView)[i].rect.map(String));
    await finish(calls[i]);
  }
  assert.deepEqual([...scene.regions.keys()],['0,0','0,-1','0,1','-1,0','1,0','-1,-1','1,-1','-1,1','1,1']);
  assert.equal(scene.frameKey,key);
});

test('mixed Auto, preview and reduced slots expand in compact RAM with a saturated GPU',async t=>{
  const {scene,calls,renderer,idle}=idleFixture(t,4);
  const p=renderer.pool;
  scene.hasVectorContent=scene.coverage=true;
  scene.layers.push({ld:[2,0]},{ld:[3,0]},{ld:[4,0]});
  scene.vectorLayers=[1,3];
  scene.completeVectors.add(3);
  scene.slots=['preview','ready','reduced','ready'].map(status=>({status}));
  scene.tileLayers[0]=[block(4,2)];
  scene.regions.set('0,0',centerRegion(scene));
  assert.deepEqual(renderedRects(scene,all),[scene.tileView.center]);
  assert.ok(p.stage(tiles(scene.tileLayers[0]),1));
  p.commit(scene.tileLayers);
  const [chunk]=p.chunks(scene.tileLayers[0]);
  const tex=chunk.tex;
  chunk.visible=true;
  p.stage=()=>assert.fail('saturated GPU must skip staging');
  idle.schedule(scene);
  t.mock.timers.tick(375);
  for (let i=0;i<8;i++) {
    p.streamed=i%2===0;
    const {jobs,opts,resolve}=calls[i];
    assert.deepEqual(jobs.map(j=>[j.layerIndex,j.bitmap]),[[0,true],[1,true],[2,true]]);
    for (const [layerIndex,step] of [[0,4],[1,2]]) {
      opts.onLayer({layerIndex,status:'ready',step,set:tiles([block(step)])});
    }
    opts.onLayer({layerIndex:2,status:'reduce'});
    resolve({cancelled:false});
    await Promise.resolve();
    assert.equal(chunk.tex,tex);
  }
  assert.equal(renderedRects(scene,all).length,9);
  assert.deepEqual(scene.regions.get('1,1').layerBlocks[2],[]);
  assert.equal(p.bytes,4);
  assert.equal(p.committed.size,17);
});

test('compact byte limit checks both the forecast and actual neighbor size',async t=>{
  const {scene,calls,idle,finish}=idleFixture(t,4,112);
  idle.schedule(scene);
  t.mock.timers.tick(375);
  await finish(calls[0],[block()]);
  await finish(calls[1],[block(),block()]);
  assert.equal(scene.regions.size,2);
  idle.schedule(scene);
  t.mock.timers.tick(375);
  await finish(calls[2],[block()]);
  assert.equal(scene.regions.size,3);
  assert.equal(calls.length,3);
});

test('an incomplete GPU stage rolls back pins before committing CPU blocks',async t=>{
  const {scene,calls,renderer,idle,finish}=idleFixture(t);
  const p=renderer.pool, stage=p.stage.bind(p);
  p.stage=(set,token)=>{stage(set,token);return false;};
  idle.schedule(scene);
  t.mock.timers.tick(375);
  await finish(calls[0],[block()]);
  assert.equal(p.bytes,0);
  assert.equal(p.committed.size,1);
  assert.equal(scene.regions.size,2);
  idle.cancel();
});

test('pan, zoom, focus, visibility reconciliation and open preempt speculative work and ignore late completion',async t=>{
  const {scene,calls,renderer,idle,cancels,finish}=idleFixture(t);
  const r=Object.assign(Object.create(Renderer.prototype),{view:{...view},frame:noop,highlightChanged:noop,
    clampScale:s=>s,cv:{clientWidth:100,clientHeight:100},onInteraction:()=>idle.schedule(scene)});
  const released=[];
  renderer.pool.cancel=token=>released.push(token);
  for (const interrupt of [()=>r.panBy(1,1),()=>r.zoomAt(1.1,1,1),()=>r.setFocus({sel:null}),
      ()=>idle.schedule(scene),idle.cancel]) {
    idle.schedule(scene);
    t.mock.timers.tick(375);
    const call=calls.at(-1);
    assert.ok(call.opts.current());
    interrupt();
    assert.ok(!call.opts.current());
    await finish(call,[block()]);
    assert.equal(scene.regions.size,1);
  }
  assert.deepEqual(cancels,[13,14,15,16,17]);
  assert.deepEqual(released,cancels);
});

test('idle upgrades replace coarse bytes and textures, and fine work is preemptible',async t=>{
  const {scene,calls,idle,finish,renderer,cancels}=idleFixture(t,100,8*56);
  const north={...view,cy:view.cy-view.height/view.s};
  idle.schedule(scene);
  t.mock.timers.tick(375);
  for (let i=0;i<8;i++) {
    assert.equal(calls[i].jobs[0].previewStep,4);
    await finish(calls[i],[block(4)]);
  }
  assert.equal(renderedRects(scene,all).length,9);
  assert.ok(!coversViewport(scene,north,3,all));
  const first=scene.regions.get('0,-1');
  const [chunk]=renderer.pool.chunks(first.layerBlocks[0]);
  assert.ok(first.coarse && chunk.tex);
  for (let i=0;i<8;i++) {
    const call=calls[8+i];
    assert.equal(call.jobs[0].previewStep,null);
    assert.deepEqual(call.jobs[0].coveredBox,calls[i].jobs[0].coveredBox);
    if (i===7) idle.cancel();
    await finish(call,[block()]);
  }
  assert.deepEqual(cancels,[28]);
  assert.ok(scene.regions.get('1,1').coarse);
  assert.equal(scene.regions.get('0,-1').coarse,false);
  assert.ok(coversViewport(scene,north,3,all));
  assert.equal(chunk.tex,null);
  assert.equal(renderer.pool.bytes,16);
});

test('freeze transfers only the last visible paint, with one backdrop and no restore or release',t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  let raf, paints=0;
  const old=globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame=fn=>{raf=fn;return 1;};
  t.after(()=>{globalThis.requestAnimationFrame=old;});
  const flush=()=>{t.mock.timers.tick(80);raf();};
  const center=[0,0,8,4], left=[0,0,4,4], right=[4,0,8,4];
  const backdrop={tileLayers:[[]],backdrop:{tileLayers:[[]]}};
  const opts={center,active:()=>[0,1],current:all,backdrop,paint:()=>paints++,
    restore:assert.fail,release:assert.fail};
  const preview=createCoveragePreview(opts);
  preview.stagePartial(0,1,left,[block()],1);
  flush();
  assert.equal(paints,0);
  assert.equal(preview.freeze(),null);
  preview.stagePartial(1,1,left,[],1);
  flush();
  preview.stagePartial(1,1,right,[block()],1);
  flush();
  assert.equal(paints,1);
  const snap=preview.freeze();
  assert.deepEqual(snap.completedTiles,[left]);
  assert.equal(snap.partialGroups.length,1);
  assert.equal(snap.backdrop.backdrop,null);
  assert.equal(snap.backdrop.tileLayers,backdrop.tileLayers);
  assert.equal(preview.wantsTiles(),false);
  preview.stage(0,tiles([]));
  preview.close();
  assert.equal(paints,1);
});

test('unaligned outer rectangles bypass the invalid coarse step',async t=>{
  const {scene,calls,idle,finish}=idleFixture(t);
  scene.tileView={...scene.tileView,w:303,h:303,center:[101,101,202,202]};
  scene.regions.set('0,0',centerRegion(scene));
  idle.schedule(scene);
  t.mock.timers.tick(375);
  for (let i=0;i<8;i++) {
    assert.equal(calls[i].jobs[0].previewStep,null);
    await finish(calls[i]);
  }
  assert.equal(calls.length,8);
  assert.ok([...scene.regions.values()].every(region=>!region.coarse));
});

test('Full, Raw and Runs packing matches spans across cropped and split chunks',()=>{
  const w=37,h=19,step=4;
  const raw=new Uint8Array(Math.ceil(w*h/8));
  const runs=[];
  const variable=n=>{while(n>=128){runs.push((n&127)|128); n>>=7;} runs.push(n);};
  for (const [gap,len] of [[13,51],[200,145],[1,8],[190,95]]) {
    variable(gap); variable(len);
  }
  const encoded={w,h,step,x:2025,y:2015,encoding:2,data:Uint8Array.from(runs),kind:8};
  spans(encoded,(a,b)=>{for(let i=a;i<b;i++) raw[i>>3]|=1<<(i&7);});
  const blocks=[encoded,{...encoded,encoding:1,data:raw,kind:3},{...encoded,encoding:0,kind:1}];
  const chunks=coverageChunks(blocks);
  assert.equal(chunks.length,1);
  assert.equal(chunks[0].blocks,blocks);
  const split=coverageChunks([...blocks,{...encoded,x:0,y:0}]);
  assert.equal(split.length,5);
  for (const c of [...chunks,...split,{...encoded,blocks,x:encoded.x+8,y:encoded.y+4,w:18,h:9}]) {
    const expected=new Uint16Array(c.w*c.h);
    for (const b of c.blocks) spans(b,(a,end)=>{
      for (let i=a;i<end;i++) {
        const x=(b.x-c.x)/step+i%b.w,y=(b.y-c.y)/step+b.h-1-Math.floor(i/b.w);
        if (x>=0 && x<c.w && y>=0 && y<c.h) expected[y*c.w+x]|=1<<b.kind;
      }
    });
    assert.deepEqual(packChunk(c),expected);
  }
  const fast={...encoded,get data(){throw Error('unexpected scan');}};
  assert.equal(coverageChunks([fast])[0].w,w);
});

test('coalesced partials retain the uploaded texture through streamed commit',async()=>{
  const bytes=packet([0x42444c4c,1,1,0,1,0,1,0,0,1,0,0,65537,1]);
  const left=packet([0,5,1,1,1,0,0,4,8],bytes),right=packet([0,5,1,1,1,4,0,8,8]);
  const batch=packet([2,6,0,0,left.length],left,packet([right.length]),right);
  assert.equal(decodeLayerPacket(batch).packets.length,2);
  assert.equal(decodeLayerPacket(batch.slice(0,-1)),null);
  const gpu=pool(1024),parts=[];
  let uploads=0,done=false;
  gpu.gl.texImage2D=()=>uploads++;
  const desktop=new Desktop(async (_,args)=>{
    assert.deepEqual(args.jobs[0].focusBox,['1','1','7','7']);
    for (const p of [batch,packet([0,0,1,3]),packet([1,255,0,0])]) args.onLayer.onmessage(p);
  },noop,class {});
  await desktop.renderLayersParallel([{layerIndex:0,layer:[1,0],coveredBox:['0','0','8','8'],focusBox:['1','1','7','7']}],{
    renderToken:42,onTile:({blocks})=>{parts.push(blocks);gpu.stage(tiles(blocks),42);},
    onLayer:({set})=>{
      assert.equal(set.blocks.tileParts[0],parts[0]);
      gpu.commit([set.blocks]);
      gpu.cancel(42);
      gpu.stage(set,43);
      done=true;
    }
  });
  assert.ok(done);
  assert.equal(uploads,1);
});

test('pointer hold defers preview uploads and paints, release resumes on the next frame',t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  let raf,paused=true,now=0,paints=0,uploads=0;
  const previous=globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame=fn=>{raf=fn;return 1;};
  t.after(()=>{globalThis.requestAnimationFrame=previous;});
  t.mock.method(performance,'now',()=>now);
  const preview=createCoveragePreview({paused:()=>paused,current:all,paint:()=>paints++,upload:()=>uploads++});
  const send=()=>preview.stagePartial(0,1,[0,0,8,8],[block()],1);
  send();
  assert.equal(raf,undefined);
  paused=false;
  preview.refresh();
  raf(); raf=null;
  assert.deepEqual([paints,uploads],[1,1]);
  send();
  assert.equal(typeof raf,'function');
  paused=true;
  raf();
  assert.deepEqual([paints,uploads],[1,1]);
  paused=false;
  preview.refresh();
  raf();
  assert.deepEqual([paints,uploads],[2,2]);
});

test('unified coarse surround stays visible under frozen HD tiles and only HD is reusable',()=>{
  const live={...view,width:100,height:80,s:1};
  const scene=makeScene(live);
  scene.coarse=scene.unified=true;
  scene.regions.set('0,0',centerRegion(scene));
  const {w,h,center}=scene.tileView;
  assert.deepEqual(renderedRects(scene,all),[[0,0,w,h]]);
  assert.equal(coversViewport(scene,live,3,all),false);
  const preview=createCoveragePreview({base:scene,center:[0,0,w,h],unified:true,active:()=>[0],
    current:all,paused:all,paint:assert.fail});
  preview.stagePartial(0,1,center,[block()],1);
  preview.stagePartial(0,1,[center[2],center[1],w,center[3]],[],1);
  const snap=preview.freeze();
  const frozen={...scene,...snap,regions:null,renderedRects:snap.completedTiles};
  assert.equal(frozen.backdrop,scene);
  assert.ok(coversViewport(frozen,{...live,cx:live.cx+80},3,all));
  assert.ok(!coversViewport(frozen,{...live,cx:live.cx-80},3,all));
  const small=expandedGrid(live,4,{bytes:0,limit:100*80*6},null,true);
  assert.ok(small.w*small.h*2<=100*80*6);
});

test('a capped stream retains inner rectangles and an incomplete stream cannot commit',async()=>{
  const left=packet([0,5,1,1,1,0,0,4,8]),right=packet([0,5,1,1,1,4,0,8,8]);
  const job={layerIndex:0,layer:[1,0],coveredBox:['0','0','8','8']};
  for (const complete of [false,true]) {
    const desktop=new Desktop(async (_,args)=>{
      args.onLayer.onmessage(left);
      if (complete) args.onLayer.onmessage(right);
      args.onLayer.onmessage(packet([0,0,1,3]));
      args.onLayer.onmessage(packet([1,255,0,0]));
    },noop,class {});
    let result;
    await desktop.renderLayersParallel([job],{
      renderToken:1,onTile:({area})=>area[0]===0,onLayer:event=>{result=event;}
    });
    if (!complete) {
      assert.equal(result.status,'error');
      assert.match(result.error.message,/Incomplete streamed layer/);
      continue;
    }
    const scene=makeScene();
    scene.unified=true;
    scene.slots[0].set=result.set;
    assert.deepEqual(renderedRects(scene,all,true),[[0,0,4,8]]);
  }
});

test('texture staging yields across frames before the final commit',async t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  let raf,now=0,count=0;
  const previous=globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame=fn=>{raf=fn;return 1;};
  t.after(()=>{globalThis.requestAnimationFrame=previous;});
  t.mock.method(performance,'now',()=>now);
  const preview=createCoveragePreview({current:all,paint:noop,upload:()=>{now+=3;count++;}});
  for(let i=0;i<5;i++) preview.stagePartial(0,1,[i,0,i+1,1],[block()],1);
  const drained=preview.drain();
  raf();
  assert.equal(count,2);
  for (const expected of [4,5]) {
    now+=16;
    t.mock.timers.tick(16);
    raf();
    assert.equal(count,expected);
  }
  await drained;
});

test('complete visible tiles upload first and freeze retains queued blocks while paused',t=>{
  let raf, now=0, paused=false, painted;
  const previous=globalThis.requestAnimationFrame;
  globalThis.requestAnimationFrame=fn=>{raf=fn;return 1;};
  t.after(()=>{globalThis.requestAnimationFrame=previous;});
  t.mock.method(performance,'now',()=>now);
  const uploads=[], left=[0,0,4,4], right=[4,0,8,4], outer=[8,0,12,4];
  const preview=createCoveragePreview({current:all,center:[0,0,12,4],focus:[0,0,8,4],
    unified:true,backdrop:{},active:()=>[0,1],paused:()=>paused,
    paint:(_layers,_groups,rects)=>{painted=rects;},upload:(_,area)=>{uploads.push(area); now+=6;}});
  for (const area of [outer,left,right]) preview.stagePartial(0,1,area,[block()],1);
  preview.stagePartial(1,1,right,[block()],1);
  raf();
  assert.deepEqual(uploads,[right]);
  assert.equal(painted,undefined);
  raf();
  assert.deepEqual(painted,[right]);
  paused=true;
  preview.stagePartial(1,1,outer,[],1);
  raf();
  const frozen=preview.freeze();
  assert.deepEqual(frozen.completedTiles,[right]);
  assert.deepEqual(frozen.deferred[0].map(t=>t.area),[outer,left]);
  assert.equal(frozen.partialGroups.flat().filter(b=>b.length).length,2);
  assert.deepEqual(uploads,[right,right]);
});

test('tile area is counted once per attempt and terminals close untouched or partial layers',()=>{
  const p=tileProgress([10,20,20,30],3);
  assert.equal(p.total,300);
  p.tile(0,1,[10,20,14,30]);
  p.tile(0,1,[10,20,14,30]);
  p.tile(1,1,[10,20,14,30]);
  assert.equal(p.done,80);
  p.tile(0,2,[10,20,12,25]);
  p.tile(0,1,[14,20,20,30]);
  assert.equal(p.done,50);
  p.finish(1); p.finish(1); p.finish(2);
  assert.equal(p.done,210);
  p.finish(0);
  assert.equal(p.done,p.total);
});

test('unsupported geometry retains only the failed layer preview and reason',async()=>{
  const b=createLayerFrameBuffer(2,'tiles');
  const coarse=tiles([block(4)]);
  b.setLayer(0,coarse,true);
  const desktop=new Desktop(async (_,args)=>{
    args.onLayer.onmessage(packet([0,4,0,0],new TextEncoder().encode('invalid boundary')));
    args.onLayer.onmessage(packet([1,255,0,0]));
  },noop,class {});
  await desktop.renderLayersParallel([{layerIndex:0,layer:[1,0]}],{renderToken:1,onLayer:ev=>{
    assert.equal(ev.status,'unsupported');
    b.reduce(ev.layerIndex,false,ev.reason);
  }});
  b.setLayer(1,tiles([block()]));
  assert.deepEqual(b.snapshot().map(s=>s.status),['reduced','ready']);
  assert.equal(b.snapshot()[0].unsupported,'invalid boundary');
  assert.equal(b.getLayer(0),coarse);
});

test('coarse prefetch uses free space, never evicts the center or holds up drain',async t=>{
  const previous=globalThis.requestAnimationFrame;
  let raf,now=0;
  globalThis.requestAnimationFrame=fn=>{raf=fn;return 1;};
  t.after(()=>{globalThis.requestAnimationFrame=previous;});
  t.mock.method(performance,'now',()=>now);
  const gpu=pool(4), uploaded=[];
  const center=[0,0,4,4], near=[4,0,8,4], far=[8,0,12,4];
  const preview=createCoveragePreview({current:all,unified:true,coarse:true,focus:center,
    center:[0,0,12,4],active:()=>[0],paint:noop,upload:(blocks,area,outer)=>{
      now+=6;
      const ok=gpu.stage(tiles(blocks),1,outer);
      uploaded.push([area,outer,ok]);
      return ok;
    }});
  for (const area of [near,far,center]) preview.stagePartial(0,1,area,[block(4)],4);
  const drained=preview.drain();
  raf();
  await drained;
  assert.deepEqual(uploaded,[[center,false,true]]);
  raf(); raf();
  assert.deepEqual(uploaded.slice(1),[[near,true,true],[far,true,false]]);
  const frozen=preview.freeze();
  assert.deepEqual(frozen.completedTiles,[near,center]);
  assert.equal(frozen.deferred[0][0].area,far);
  assert.equal(gpu.bytes,4);
  const hidden=pool(2), keep=[block()];
  hidden.stage(tiles(keep),1);
  hidden.commit([keep]);
  assert.equal(hidden.stage(tiles([block()]),2,true),false);
  assert.ok(hidden.chunks(keep)[0].tex);
});

test('crossing tiles split center and surround, retry rolls both back and empty terminals settle',()=>{
  const p=tileProgress([0,0,12,8],2,[2,2,10,6]);
  assert.deepEqual([p.total,p.centerTotal,p.outerTotal],[192,64,128]);
  p.tile(0,1,[0,0,6,8]);
  p.tile(0,1,[0,0,6,8]);
  assert.deepEqual([p.done,p.centerDone,p.outerDone],[48,16,32]);
  p.tile(0,2,[2,2,6,6]);
  p.tile(0,1,[6,0,12,8]);
  assert.deepEqual([p.done,p.centerDone,p.outerDone],[16,16,0]);
  p.tile(0,2,[10,0,14,8]);
  assert.deepEqual([p.done,p.centerDone,p.outerDone],[32,16,16]);
  p.finish(0); p.finish(1); p.finish(1);
  assert.deepEqual([p.done,p.centerDone,p.outerDone],[192,64,128]);
  const single=tileProgress([0,0,4,4],1);
  single.tile(0,1,[0,0,4,2]);
  assert.deepEqual([single.centerDone,single.outerTotal],[8,0]);
});

test('a full pool still reveals visible tiles but context loss does not',async t=>{
  const old=globalThis.requestAnimationFrame;
  let raf;
  globalThis.requestAnimationFrame=fn=>{raf=fn;return 1;};
  t.after(()=>{globalThis.requestAnimationFrame=old;});
  const center=[0,0,4,4], blocks=[block(1,4)];
  for (const lost of [false,true]) {
    const preview=createCoveragePreview({center,focus:center,unified:true,current:all,
      active:()=>[0],paint:noop,upload:()=>false,contextLost:()=>lost});
    preview.stagePartial(0,1,center,blocks,1);
    const drained=preview.drain();
    raf();
    await drained;
    const snap=preview.freeze();
    assert.deepEqual(snap.completedTiles,lost ? [] : [center]);
    assert.equal(snap.partialGroups[0]?.[0],lost ? undefined : blocks);
  }
});

test('multi-chunk staging only rolls back newly created textures',()=>{
  const gpu=pool(4), keep=[block()], a=[block()], b=[block()];
  const combined=[...keep,...a,...b];
  combined.tileParts=[keep,a,b];
  assert.ok(gpu.stage(tiles(keep),1));
  assert.equal(gpu.stage(tiles(combined),1),false);
  assert.equal(gpu.bytes,2);
  assert.ok(gpu.chunks(keep)[0].tex);
  assert.ok(!gpu.chunks(a)[0].tex && !gpu.chunks(b)[0].tex);
});

test('unified settled fallback layers reuse surround but a missing layer and coarse frames cannot',()=>{
  const live={...view,width:240,height:160,s:1};
  const scene=makeScene(live,4);
  scene.unified=true;
  scene.layers=[{},{}];
  scene.slots=[{status:'preview'},{status:'reduced'}];
  scene.regions.set('0,0',centerRegion(scene));
  const pan={...live,cx:live.cx+10};
  assert.ok(coversViewport(scene,pan,3,all));
  assert.ok(!coversViewport({...scene,coarse:true},pan,3,all));
  scene.slots[0].status='missing';
  assert.ok(!coversViewport(scene,pan,3,all));
});

test('fine scissors free only a fully occluded coarse texture including its halo',()=>{
  const gpu=pool(2), blocks=[{...block(4),x:8,y:8}];
  assert.ok(gpu.stage(tiles(blocks),1));
  gpu.commit([blocks]);
  const [c]=gpu.chunks(blocks);
  const r=Object.assign(Object.create(WebGLRenderer.prototype),{
    pool:gpu,previewToken:2,cv:{width:20,height:20},cu:{},res:{passes:[{width:1}]},
    gl:{useProgram:noop,uniform2f:noop,uniform1f:noop,uniform1i:noop,uniform3f:noop},
    scene:{tileView:{cx:0,cy:0,w:20,h:20,s:1,dpr:1},tileLayers:[blocks]}
  });
  const check=clips=>r.prepareCoverage({v:{cx:0,cy:0,s:1},dpr:1,W:20,H:20,coveredByFine:clips},
    0,0,[0,0,0]).covered.has(c);
  assert.equal(check([[5,5,10,15],[10,5,14,15]]),false);
  assert.ok(c.visible);
  assert.ok(check([[5,5,10,15],[10,5,15,15]]));
  assert.equal(c.visible,false);
  assert.ok(gpu.stage(tiles([block()]),2));
  assert.equal(c.tex,null);
  gpu.cancel(2);
  assert.ok(gpu.upload(c,null,true));
});
