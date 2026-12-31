import {MAX_VECTOR_INST} from '../ui/render/geometry.js';
import assert from 'node:assert/strict';
import test from 'node:test';
import {vectorLimitReason, estimateScopeElements, decideAtomicMode, canReuseVectors, vectorByteBudget, vectorBlockBytes} from '../ui/render/scope-mode.js';
import {packGeometry} from '../ui/render/gpu-geo.js';
import {publish} from '../ui/render/lldb.js';
import {WebGLRenderer} from '../ui/render/webgl.js';
import {collectLocalPages} from '../ui/render/queries.js';
import {assemble, inventory, vectorPlacements} from '../ui/render/scene.js';
import {sanitizePerformanceSettings} from '../ui/render/cache-settings.js';
import {missingLayers} from '../ui/render/progressive.js';
import {parallelLayerJob} from '../ui/workbench.js';

const all = () => true;

test('vector budget counts coordinates, typed or LLDB string ordinals and UTF-8 labels', () => {
  const mib = 1024 * 1024;
  assert.deepEqual([128,512,4096].map(vectorByteBudget), [64,128,256].map(n => n * mib));
  const labels = ['a','层'].map(s => new TextEncoder().encode(s));
  const block = {xy:new Int32Array(4), labels};
  assert.equal(vectorBlockBytes({...block,ordinals:new Uint32Array(2)}),16+8+4);
  assert.equal(vectorBlockBytes({...block,ordinals:['1','18446744073709551615']}),16+16+4);
  assert.equal(vectorBlockBytes({}),0);
});

test('LLDB enforces remaining bytes across blocks including label payloads before publication', () => {
  const key = {revision:'1',view:'1',request:'1',tx_id:'1',layer:[1,0],group:0,
    covered_box:['0','0','16','16'],step:1,target:'vectors',kinds:15,expected:null};
  const binary = Buffer.alloc(56+8+8+3);
  binary.write('LLDB');
  binary[4]=binary[8]=binary[16]=binary[24]=binary[48]=1;
  binary[32]=19;
  binary[37]=3;
  binary.set([2,65,66],72);
  const messages = [
    {control:{...key,op:'tx_begin'}},
    ...['0','1'].map(sequence=>({control:{...key,op:'frame',sequence},binary})),
    {control:{...key,op:'tx_commit',complete:true,count:'2'}}
  ];
  const read = limit => publish(messages,key,()=>true,511,limit);
  assert.equal(read(36).blocks.length,2);
  for (const limit of [15,35]) assert.throws(()=>read(limit),{code:'VECTOR_LIMIT',reason:'vector_bytes'});
});

test('geometry limits reject oversized textures and GPU buffers before packing or replacing the scene', () => {
  const gl = {MAX_TEXTURE_SIZE:3379, getParameter(key) { assert.equal(key, this.MAX_TEXTURE_SIZE); return 4096; }};
  const oversized = {length:4 * (4096 * 4096 + 1)};
  for (const field of ['rectsArr','edgesArr']) {
    assert.throws(() => packGeometry(gl,[{layers:[{[field]:oversized}]}]),
      {code:'VECTOR_LIMIT',reason:'texture_size',maxTex:4096,
        rectRows:field==='rectsArr'?4097:1,edgeRows:field==='edgesArr'?4097:1});
  }
  const structs = [{layers:[{rectsArr:{length:8},edgesArr:{length:4},trisArr:{length:6}}]}];
  const limit = {code:'VECTOR_LIMIT',reason:'gpu_bytes',bytes:72,maxBytes:71};
  assert.throws(() => packGeometry(gl,structs,null,71),limit);
  const geo = {}, scene = {};
  const renderer = Object.assign(Object.create(WebGLRenderer.prototype), {gl,geo,scene,vectorByteLimit:71});
  assert.throws(() => renderer.load({structs}),limit);
  assert.throws(() => renderer.setScene({structs},true),limit);
  assert.equal(renderer.geo,geo);
  assert.equal(renderer.scene,scene);
});

function fixture() {
  const scene = {roots:[1], layers:[{ld:[1,0]}, {ld:[2,0]}], structs:[null,
    {node:1, layerElements:[[0,2]], refs:[{s:2,cols:2,rows:3},{s:3}]},
    {node:2, layerElements:[[1,5]], refs:[{s:3},{s:3}]},
    {node:3, ranges:[[0,6]], physical:new Map([[0,new Set(['1,0'])]]), refs:[]}
  ]};
  return scene;
}

test('shared subtrees at different remaining depths, arrays, roots and visibility', () => {
  const scene = fixture();
  const count = (depth,shown=all) => estimateScopeElements(scene,[1],depth,shown,123);
  assert.equal(count(0).count,0);
  assert.equal(count(1).count,2);
  assert.equal(count(2).count,39);
  assert.deepEqual(count(null),{count:123,visibleInstances:20,hasDiskRefs:false,overLimit:false});
  assert.equal(count(null,i=>i===0).count,93);
  assert.equal(estimateScopeElements(scene,[2,3],null,all,25).count,26);
  scene.structs[1].refs[0].cols = Number.MAX_SAFE_INTEGER;
  assert.equal(count(null).count,Number.MAX_SAFE_INTEGER);
  assert.ok(count(null).overLimit);
});

test('disk child counts are independent of own geometry and respect depth and visibility', () => {
  const scene = inventory({inventory:{roots:[1],layers:[[1,0],[2,0]],structs:[
    {node:1,layerElements:[[0,2]],diskSubtreeElements:[[1,900]],refsOnDisk:true,diskLayers:['2,0']}
  ]}});
  assert.deepEqual(estimateScopeElements(scene,[1],0,all,2),{count:0,visibleInstances:0,overLimit:false,hasDiskRefs:false});
  assert.deepEqual(estimateScopeElements(scene,[1],1,all,2),{count:2,visibleInstances:1,overLimit:false,hasDiskRefs:true});
  assert.deepEqual(estimateScopeElements(scene,[1],2,all,2),{count:902,visibleInstances:1,overLimit:true,hasDiskRefs:true});
  assert.equal(estimateScopeElements(scene,[1],null,i=>!i,2).hasDiskRefs,false);
  delete scene.structs[1].diskLayers;
  assert.equal(estimateScopeElements(scene,[1],null,all,1000).hasDiskRefs,true);
});

test('whole local page fetch ignores instance multiplicity, stops at requested depth', () => {
  const scene = fixture();
  assert.deepEqual(collectLocalPages(scene,[2], '1,0',null,{maxDepth:0}).pages,[]);
  assert.deepEqual(collectLocalPages(scene,[2], '1,0',null,{maxDepth:1}).pages,[]);
  assert.deepEqual(collectLocalPages(scene,[1,2],'1,0',null,{maxDepth:2}).pages,[[3,0]]);
  scene.structs[3].refsOnDisk=true;
  assert.equal(collectLocalPages(scene,3,'1,0',null,{maxDepth:0}).incomplete,false);
  assert.equal(collectLocalPages(scene,3,'1,0',null,{maxDepth:1}).incomplete,true);
  assert.equal(collectLocalPages(scene,1,'1,0').incomplete,true);
});

test('atomic decision at the exact limit, explicit preferences and forced vector views', () => {
  const scene = fixture();
  const mode = opts => decideAtomicMode({scene,roots:[1],preference:0,threshold:123,isLayerShown:all,...opts});
  assert.equal(mode({}),'vectors');
  assert.equal(mode({threshold:122}),'coverage');
  assert.equal(mode({preference:2}),'coverage');
  for (const forced of [{maxDepth:0},{maxDepth:1},{localRoot:2},{inPlaceContext:true},{unsupportedBitmap:true}])
    assert.equal(mode({preference:2,...forced}),'vectors');
  assert.equal(mode({vectorOverflow:true}),'coverage');
  scene.structs[1].refsOnDisk=true;
  assert.equal(mode({}),'coverage');
  assert.equal(mode({preference:1}),'vectors');
});

test('presentation-only changes reuse vectors, visibility changes fetch missing layers or switch all', () => {
  const key = {recordingId:'a',revision:1,generation:1,mode:0,root:null,maxDepth:null,threshold:100};
  const scene = {...fixture(),vectorScope:key,vectorScopeComplete:true,slots:[{status:'ready'},{status:'missing'}]};
  const shown = i => i===0;
  for (const change of [{cx:12},{s:0.5},{width:123},{sel:{}},{context:'1/2',submission:0}])
    assert.ok(canReuseVectors(scene,{...key,...change},shown));
  for (const change of [{root:2},{maxDepth:0},{generation:2},{mode:1},{threshold:101}])
    assert.ok(!canReuseVectors(scene,{...key,...change},shown));
  assert.ok(!canReuseVectors(scene,key,all));
  assert.deepEqual(missingLayers(scene.slots,all),[1]);
  const mode = isLayerShown => decideAtomicMode({...key,scene,roots:[1],isLayerShown});
  assert.equal(mode(shown),'vectors');
  assert.equal(mode(all),'coverage');
  const job = parallelLayerJob(1,[2,0],{coarse:false},false,1,[],true);
  assert.ok(job.wholeScope && job.preferVectors && !job.bitmap);

  // Web/embed complete structure-local vectors set vectorReusable without vectorScopeComplete.
  const webScene = {...fixture(),vectorScope:key,vectorScopeComplete:false,vectorReusable:true,
    slots:[{status:'ready'},{status:'missing'}]};
  for (const change of [{cx:99},{s:3.5},{width:800}])
    assert.ok(canReuseVectors(webScene,{...key,...change},shown));
  for (const change of [{root:2},{maxDepth:0},{generation:2},{mode:1}])
    assert.ok(!canReuseVectors(webScene,{...key,...change},shown));
  assert.ok(!canReuseVectors(webScene,key,all));
});

test('explicit vectors load deferred placements once, with a bounded instance count', async () => {
  const s = {node:1,refsOnDisk:true,refCount:2,diskLayers:new Set(['1,0'])};
  const scene = {...fixture(),inventoryStructs:[null,s]};
  const offsets = [];
  const read = async (id,offset) => {
    offsets.push(offset);
    return {refs:[{ordinal:offset,s:2,origin:[offset,0]}]};
  };
  const hidden = await vectorPlacements(scene,[1],null,read);
  assert.equal(hidden.size,0);
  const visible = await vectorPlacements(scene,[0],hidden,read);
  assert.equal(visible.get(1).length,2);
  await vectorPlacements(scene,[0],visible,read);
  s.refCount = 1_000_000;
  assert.equal(await vectorPlacements(scene,[0],null,read),null);
  assert.deepEqual(offsets,[0,1]);
});

test('legacy and custom desktop thresholds', () => {
  for (const [vectorAutoThreshold,n] of [[undefined,100000],[1,1000],[90000000,50000000],[456789,456789]])
    assert.equal(sanitizePerformanceSettings({vectorAutoThreshold}).vectorAutoThreshold,n);
});

test('hidden arrays consume no visible instances, pickable subpixel detail survives',async()=>{
  const {localPick}=await import('../ui/render/inspector.js');
  const {walk,IDENT}=await import('../ui/render/geometry.js');
  const {Renderer}=await import('../ui/render/renderer.js');
  const leaf=l=>({bbox:[0,0,1,1],layers:[{l,rectsArr:[0,0,1,1],rectElArr:['9']}],
    texts:[],refs:[],layerElements:[[l,1]]});
  const ref=(s,cols)=>({s,m:IDENT,cols,rows:2,dc:[2,0],dr:[0,2],ordinal:1});
  const root={bbox:[0,0,3000000,4],layers:[],texts:[],refs:[ref(1,1100000),ref(2,3)]};
  const structs=[root,leaf(0),leaf(1)];
  const scene={structs,layers:[{ld:[1,0]},{ld:[2,0]}],vectorScopeComplete:true};
  assert.ok(estimateScopeElements(scene,[0],null,all,0).visibleInstances>MAX_VECTOR_INST);
  assert.equal(estimateScopeElements(scene,[0],null,i=>i===1,0).visibleInstances,7);
  const renderer=Object.assign(Object.create(Renderer.prototype),{scene,vis:[false,true],view:{s:0.01},
    entryVis:[false,true],res:{layers:[{entries:[0]},{entries:[1]}]},viewArea:()=>root.bbox});
  const frame=renderer.collect({v:renderer.view},[0]);
  assert.equal(frame.truncated,false);
  assert.equal(frame.inst.get(2).length,6);
  assert.equal(frame.inst.has(1),false);
  const hit=localPick(renderer,0,[4,2,5,3],'through').hits[0];
  assert.deepEqual([hit.ordinal,hit.path[0].col,hit.path[0].row],['9',2,1]);
  renderer.maxDepth=0;
  assert.ok(localPick(renderer,0,[4,2,5,3],'through').hits.every(h=>h.ordinal==null));
  renderer.maxDepth=1;
  assert.ok(localPick(renderer,0,[4,2,5,3],'through').hits.every(h=>h.ordinal==null));
  for (const budget of [6,7]) {
    let truncated=false;
    walk(structs,[0],1,root.bbox,{noLod:true,include:i=>i!==1,inst(){},onTruncate(){truncated=true;}},false,budget);
    assert.equal(truncated,budget===6);
  }
});

test('vector retry rejects known instance and cumulative disk placement overflow',()=>{
  const pairs=new Set(['1,0']);
  const stats={estimate:{visibleInstances:MAX_VECTOR_INST+1,hasDiskRefs:true}};
  assert.equal(vectorLimitReason(stats,[],pairs),'instance_limit');
  stats.estimate.visibleInstances=1;
  const refs=[{refsOnDisk:true,refCount:120000},{refsOnDisk:true,refCount:80001}];
  assert.equal(vectorLimitReason(stats,refs,pairs),'disk_refs');
  refs[1].diskLayers=['2,0'];
  assert.equal(vectorLimitReason(stats,refs,pairs),null);
});

test('page uniqueness is independent of whole scope reuse',()=>{
  const b={node:0,page:0,kind:2,stride:4,xy:[0,0,1,1,0,0,1,1],ordinals:['0','0']};
  const render=unique=>assemble({structs:[{node:0,ranges:[[0,0]],layers:[]}],layers:[{ld:[1,0]}],
    vectorScopeComplete:false},[{blocks:[b]}],null,unique).structs[0].layers[0].edgeElArr;
  assert.deepEqual(render(true),['0','0']);
  assert.deepEqual(render(false),['0']);
});
