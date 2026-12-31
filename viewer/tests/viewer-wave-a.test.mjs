import test from 'node:test';
import assert from 'node:assert/strict';
import {Renderer} from '../ui/render/renderer.js';
import {WebGLRenderer, CoveragePool, isSoftwareWebGL} from '../ui/render/webgl.js';
import {gestures} from '../ui/render/gestures.js';
import {nextPollDelay, watchPanelWake} from '../ui/shells/panel.js';
import {formatRenderProgress, setRenderProgress, updateCursor} from '../ui/workbench.js';
import {createCoveragePreview, sameGrid, visibleFirst} from '../ui/render/progressive.js';

const noop = () => {};
function environment(t) {
  const queue = new Map();
  let seq = 0;
  const globals = {
    window: Object.assign(new EventTarget(), {devicePixelRatio:2}),
    document: Object.assign(new EventTarget(), {createElement:()=>({style:{}}),body:{append:noop}}),
    getComputedStyle:()=>({}),
    requestAnimationFrame:fn=>{ queue.set(++seq,fn); return seq; },
    cancelAnimationFrame:id=>queue.delete(id)
  };
  for (const [key,value] of Object.entries(globals)) {
    const old = globalThis[key];
    globalThis[key] = value;
    t.after(()=>{ if (old === undefined) delete globalThis[key]; else globalThis[key] = old; });
  }
  return () => {
    const frames = [...queue.values()];
    queue.clear();
    frames.forEach(fn=>fn());
  };
}

function renderer() {
  const ctx = {setTransform:noop, clearRect:noop, setLineDash:noop, strokeRect:noop};
  const canvas = () => ({style:{},clientWidth:200,clientHeight:100,getContext:()=>ctx,
    focus:noop,setPointerCapture:noop});
  const r = new Renderer(canvas(),canvas());
  r.software = true;
  r.scene = {displayRoot:null,coverage:true,hasVectorContent:false,structs:[],roots:[],
    layers:[{ld:[1,0]}],tiles:[{l:0}],tileView:{s:1}};
  r.entryVis = r.vis = [true];
  return r;
}

test('render progress distinguishes both preview passes from single-pass rendering in zh and en',()=>{
  const zh = (cn,en) => cn, en = (cn,en) => en;
  for (const [coarse,multiPass,visibleHD,chinese,english] of [
    [true,true,false,'粗略预览…','Coarse preview…'],
    [false,true,false,'高清精绘…','Refining…'],
    [false,true,true,'预绘周边…','Caching surround…'],
    [false,false,false,'高清渲染…','Rendering…']
  ]) {
    assert.equal(formatRenderProgress(coarse,multiPass,visibleHD,zh),chinese);
    assert.equal(formatRenderProgress(coarse,multiPass,visibleHD,en),english);
  }
  assert.equal(formatRenderProgress(false,false,false,zh,false),'渲染中…');
  assert.equal(formatRenderProgress(false,false,false,en,false),'Rendering…');
});

test('two progress fills advance independently and reset on completion or cancellation',t=>{
  environment(t);
  const nodes = {'.render-progress-label':{},'.coarse':{style:{}},'.fine':{style:{}}};
  const pill = {querySelector:key=>nodes[key]};
  document.getElementById = ()=>pill;
  function check(text, done, coarse, multi, a, b) {
    setRenderProgress(text,done,4,coarse,multi);
    assert.equal(pill.hidden,!text);
    assert.equal(nodes['.render-progress-label'].textContent,text);
    assert.deepEqual([nodes['.coarse'].style.width,nodes['.fine'].style.width],[a+'%',b+'%']);
  }
  for (const i of [0,1,4]) check('coarse',i,true,true,i*25,0);
  for (const i of [0,2,4]) check('fine',i,false,true,100,i*25);
  check('',4,false,true,0,0);
  for (const i of [0,2,4]) check('single',i,false,false,0,i*25);
  check('coarse',1,true,true,25,0);
  setRenderProgress('');
  assert.ok(pill.hidden);
  assert.equal(nodes['.coarse'].style.width,'0%');
  assert.equal(nodes['.fine'].style.width,'0%');
});

test('masked and debug renderer detection tolerate unavailable or blocked queries',()=>{
  const gl = {RENDERER:1,getParameter:()=> 'WebGL renderer',getExtension:()=>null};
  assert.equal(isSoftwareWebGL(gl),false);
  gl.getExtension = () => ({UNMASKED_RENDERER_WEBGL:2});
  for (const name of ['SwiftShader','LLVMpipe','softpipe','Software','Microsoft Basic Render Driver',
    'Mesa Offscreen','ANGLE Direct3D WARP','ANGLE NVIDIA']) {
    gl.getParameter = key => key === 2 ? name : 'generic';
    assert.equal(isSoftwareWebGL(gl),name !== 'ANGLE NVIDIA');
  }
  gl.getExtension = () => {throw Error();};
  gl.getParameter = () => 'SwiftShader';
  assert.equal(isSoftwareWebGL(gl),true);
  gl.getParameter = () => {throw Error();};
  assert.equal(isSoftwareWebGL(gl),false);
});

test('CSS preview uses immutable coordinates, preserves pixels, reanchors and finishes at native DPR',t=>{
  const flush = environment(t), r = renderer();
  r.draw();
  r.dragging = true;
  r.panBy(10,5); flush();
  r.panBy(12,4); flush();
  assert.equal(r.cv.style.transform,'translate(22px, 9px) scale(1)');
  assert.equal(r.ov.style.transform,undefined);
  assert.equal(r.anchor.cx,0);
  assert.equal(r.cv.width,400);
  r.panBy(70,0); flush();
  assert.equal(r.anchor.cx,-92);
  assert.equal(r.cv.width,200);
  assert.equal(r.cv.style.transform,'');
  r.panBy(3,1); flush();
  assert.equal(r.cv.style.transform,'translate(3px, 1px) scale(1)');
  r.draw();
  assert.equal(r.cv.width,400);
  assert.equal(r.interacting,false);
  r.frame(true); r.frame(); r.frame(true);
  assert.equal(r._txDirty,true);
  flush();
  assert.equal(r.cv.style.transform,'');
  assert.equal(r.interacting,false);
  r.cv.clientWidth++;
  r.frame(true); flush();
  assert.equal(r.cv.width,402);
  assert.equal(r.interacting,false);
});

test('hardware preview requires consecutive slow frames and yields to ruler and rubber band',t=>{
  const flush=environment(t), r=renderer();
  r.software=false;
  let now=0, duration=19;
  t.mock.method(performance,'now',()=>now);
  r.paint=()=>{now+=duration;};
  r.draw();
  r.dragging=true;
  duration=10;
  r.panBy(2,0); flush();
  assert.ok(!r.cv.style.transform);
  duration=19;
  for (let i=0;i<2;i++) {
    r.panBy(2,0); flush();
    assert.ok(!r.cv.style.transform);
  }
  r.panBy(2,0); flush();
  assert.ok(r.cv.style.transform);
  r.rulerState={active:true};
  assert.equal(r.previewTransform(r.anchor),false);
  r.rulerState=null;
  r.rubber=[1,1,2,2];
  assert.equal(r.previewTransform(r.anchor),false);
});

test('wheel debounce and all drag termination paths restore a full frame',t=>{
  const flush = environment(t), r = renderer();
  t.mock.timers.enable({apis:['setTimeout']});
  r.draw();
  gestures(r.ov,r,{close:noop,changing:noop,cursor:noop,schedule:noop});
  const e = {offsetX:100,offsetY:50,button:1,pointerId:1,preventDefault:noop,deltaY:-100};
  r.ov.onwheel(e); flush();
  assert.match(r.cv.style.transform,/scale\(1\./);
  t.mock.timers.tick(89);
  assert.ok(r.interacting);
  t.mock.timers.tick(1); flush();
  assert.equal(r.interacting,false);
  for (const method of ['onpointerup','onpointercancel','onlostpointercapture']) {
    r.ov.onpointerdown(e);
    r.ov.onpointermove({...e,offsetX:105}); flush();
    assert.ok(r.cv.style.transform);
    r.ov[method](e); flush();
    assert.equal(r.interacting,false);
    assert.equal(r.cv.style.transform,'');
  }
});

test('resident coverage draws ordinary picks and disk placements without any walks',t=>{
  const flush = environment(t), r = renderer();
  r.gl = {};
  r.collect = () => assert.fail('unexpected collect');
  for (const kind of ['el','text','inst','box']) {
    r.select({kind,wb:[0,0,2,2],m:[1,0,0,1,0,0],x:0,y:0}); flush();
    assert.equal(r.hasHighlight(),true);
    r.dragging = true;
    r.panBy(5,0); flush();
    assert.equal(r.lastFrame.dpr,1);
    assert.ok(!r.cv.style.transform);
  }
  r.select({kind:'inst',diskPlacement:true,m:null,wb:null}); flush();
  assert.equal(r.hasHighlight(),false);
  assert.equal(r.lastFrame.dpr,2);
});

test('mixed element selection prunes bitmap branches, source locations refresh after interaction',t=>{
  const flush=environment(t), r=renderer();
  const m=[1,0,0,1,0,0];
  const cell=()=>({bbox:[-20,-20,20,20],texts:[],layers:[],refs:[]});
  const structs=[cell(),cell(),cell()];
  structs[0].refs=[{s:1,m},{s:2,m}];
  structs[2].layers.push({l:0});
  Object.assign(r.scene,{hasVectorContent:true,structs,roots:[0]});
  r.res={layers:[{entries:[0]}]};
  r.select({kind:'el',el:1,si:2,m}); flush();
  assert.deepEqual([...r.lastFrame.inst.keys()],[0,2]);
  r.software=false;
  let walks=0;
  r.collect=(...args)=>{walks++; return Renderer.prototype.collect.call(r,...args);};
  r.setFocus({sel:null,lineHl:{structs:new Map(),refs:new Set()}}); flush();
  r.dragging=true;
  r.panBy(5,5); flush();
  r.panBy(5,5); flush();
  assert.equal(walks,1);
  r.dragging=false;
  r.frame(); flush();
  assert.equal(walks,2);
});

test('mixed pans repaint live until two slow frames or software rendering require a blit',t=>{
  const flush = environment(t), r = renderer(), calls = [];
  r.scene.hasVectorContent = true;
  r.software = false;
  let now = 0, duration = 10;
  t.mock.method(performance,'now',()=>now);
  r.paint = f => { calls.push(['paint',f.v.cx]); now += duration; };
  r.savePan = () => calls.push(['save']);
  r.blitPan = () => { calls.push(['blit']); return true; };
  r.draw();
  assert.deepEqual(calls.splice(0),[['paint',0],['save']]);
  r.dragging = true;
  r.panBy(1,0); flush();
  assert.deepEqual(calls.splice(0),[['paint',-1]]);
  duration = 19;
  for (let i=0;i<2;i++) {
    r.panBy(1,0); flush();
  }
  assert.deepEqual(calls.splice(0),[['paint',-2],['paint',-3]]);
  // Exercise paintFrame directly so CSS preview cannot intercept the fallback.
  assert.equal(r.slowFrames,2);
  r.paintFrame();
  assert.deepEqual(calls.splice(0),[['blit']]);
  assert.equal(r.slowFrames,0);
  r.software = true;
  r.paintFrame();
  assert.deepEqual(calls,[['blit']]);
});

test('mixed pan source rejects stale selection, line highlight, dim settings and visibility',t=>{
  environment(t);
  const r = renderer();
  r.gl = {isContextLost:()=>false,clear:noop,bindFramebuffer:noop,blitFramebuffer:noop};
  r.panBuffer = {w:400,h:200};
  r.size();
  r.sel = {kind:'el',els:new Set([1]),m:[1,0,0,1,0,0]};
  const f = {v:r.view,dpr:2,bg:'#fff',tick:0};
  for (const mutate of [()=>r.sel={...r.sel},()=>r.lineHl={},()=>r.dimSettings.strength=0.1,
    ()=>r.dimSettings.mode='both',()=>r.entryVis[0]=false]) {
    r.mixedFrame = {state:r.frameState()};
    WebGLRenderer.prototype.savePan.call(r,f);
    assert.equal(WebGLRenderer.prototype.blitPan.call(r,f),true);
    mutate();
    assert.equal(r.matchesState(r.mixedFrame.state),false);
    assert.equal(WebGLRenderer.prototype.blitPan.call(r,f),false);
  }
});

test('minimal skips cursor DOM access after ruler updates, embed deduplicates text',t=>{
  environment(t);
  let moves=0,writes=0;
  const ruler = {active:true,onMove:()=>{ moves++; return {pt:[4,6]}; }};
  updateCursor(ruler,{active:()=>true},[0,0],[2,3]);
  assert.equal(moves,1);
  const cursor = {set textContent(v){this.value=v;writes++;},get textContent(){return this.value;}};
  document.getElementById = () => cursor;
  for (let i=0;i<2;i++) updateCursor(ruler,null,[0,0],[2,3]);
  assert.equal(cursor.value,'4, 6 dbu');
  assert.equal(writes,1);
});

test('panel delay caps at 3s and only visible or focused windows wake until pagehide',t=>{
  environment(t);
  assert.deepEqual([0,1,2,3,4,100].map(nextPollDelay),[850,850,1200,1800,3000,3000]);
  let wakes = 0;
  watchPanelWake(()=>wakes++);
  const change = () => document.dispatchEvent(new Event('visibilitychange'));
  document.hidden=true; change();
  document.hidden=false; change();
  window.dispatchEvent(new Event('focus'));
  assert.equal(wakes,2);
  window.dispatchEvent(new Event('pagehide'));
  change(); window.dispatchEvent(new Event('focus'));
  assert.equal(wakes,2);
});

test('desktop previews coalesce out-of-order tiles, retain delayed vectors and restore on cancel',t=>{
  const flush = environment(t);
  t.mock.timers.enable({apis:['setTimeout']});
  const frames = [], base = {tileLayers:[['coarse0'],['coarse1'],['coarse2']]};
  const preview = createCoveragePreview({base,current:()=>true,
    paint:layers=>frames.push(layers),restore:()=>frames.push(base.tileLayers)});
  const tile = i => ({begin:{target:'tiles'},blocks:['fine'+i]});
  preview.stage(2,tile(2)); flush();
  preview.stage(1,{begin:{target:'vectors'},blocks:[{}]});
  preview.stage(0,tile(0)); flush();
  assert.deepEqual(frames[0],[['coarse0'],['coarse1'],['fine2']]);
  assert.deepEqual(frames[1],[['fine0'],['coarse1'],['fine2']]);
  preview.stage(1,tile(1)); preview.close(); preview.close();
  t.mock.timers.tick(80); flush();
  assert.equal(frames.length,3);
  assert.deepEqual(frames[2],[['coarse0'],['coarse1'],['coarse2']]);
  assert.deepEqual(visibleFirst([2,0,1],[{layers:[2]},{layers:[1,0,1]}],[false,true]),[1,0,2]);
  assert.equal(sameGrid({cx:2},{cx:3}),false);
});

test('preview paint borrows the surface without committing or mutating vector geometry',t=>{
  environment(t);
  const r=renderer(), original=r.scene, res={entries:[],layers:[]};
  r.pool={commit:()=>assert.fail('early commit')};
  r.paint=function(f) {
    assert.equal(this.previewToken,42);
    assert.equal(this.scene.hasVectorContent,false);
    assert.equal(f.inst.size,0);
    assert.ok(f.coverage);
  };
  r.previewCoverage({...original},res,42);
  assert.equal(r.scene,original);
  assert.equal(r.res,null);
});

test('GPU pressure preserves staged textures and retains ownership through preview reads',()=>{
  const gl={createTexture:()=>({}),deleteTexture:noop,activeTexture:noop,bindTexture:noop,
    texParameteri:noop,pixelStorei:noop,texImage2D:noop};
  const pool=new CoveragePool(gl,2);
  const set=()=>({begin:{target:'tiles'},blocks:[{x:0,y:0,w:1,h:1,step:1,encoding:0,kind:0}]});
  const a=set(),b=set();
  pool.stage(a,1);
  const chunk=pool.chunks(a.blocks)[0], tex=pool.upload(chunk);
  pool.stage(b,1);
  assert.ok(tex);
  assert.equal(chunk.tex,tex);
  assert.equal(pool.lru.get(chunk),1);
  pool.cancel(1);
  assert.equal(pool.bytes,0);
});
