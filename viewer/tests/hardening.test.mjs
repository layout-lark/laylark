import test from 'node:test';
import assert from 'node:assert/strict';
import {guard,intervals,occurrence,queryGuards,searchPages,submissions} from '../ui/workbench.js';
import {diagnosticLocation} from '../ui/explorer.js';
import {Session} from '../ui/shells/session.js';
import {drafts,guarded,Wasm} from '../ui/shells/wasm.js';
import {Renderer} from '../ui/render/renderer.js';
import {projection} from '../ui/render/tiles.js';
import {paint} from '../ui/assertions.js';

test('diagnostics resolve full keys, relative module names and Worker draft paths',()=>{
  const modules=['app','lib'].map(root=>({root,file:'main.lyk',path:'draft/'+root+'/main.lyk'}));
  const expected={root:'app',file:'main.lyk',line:2,col:17};
  for (const [root,file] of [['app','app/main.lyk'],['app','main.lyk'],['workspace','app/main.lyk'],
    [undefined,'app/main.lyk'],[0,'draft/app/main.lyk']]) {
    assert.deepEqual(diagnosticLocation(modules,{root,file,line:2,col:17}),expected);
  }
  assert.equal(diagnosticLocation(modules,{file:'main.lyk'}),undefined);
  assert.equal(diagnosticLocation(modules,{root:'lib',file:'main.lyk'}).root,'lib');
});

test('retained Inspector actions capture the new view and reject superseded work',async()=>{
  let view=1;
  const context=['worker1/2',0,0];
  const {capture,action}=queryGuards(()=>context.slice(),()=>view);
  const pick=capture(), published=[];
  const source=action(()=>published.push('source'));
  const replay=action(async current=>{
    await Promise.resolve();
    if (current()) published.push('replay');
  });
  const second=action(current=>{ if (current()) published.push('child'); });
  view++;
  assert.equal(pick(),false);
  source();
  await replay();
  second();
  const pending=replay();
  view++;
  await pending;
  for (let i=0;i<context.length;i++) {
    const original=context[i];
    context[i]='changed';
    source();
    await replay();
    second();
    context[i]=original;
  }
  assert.deepEqual(published,['source','replay','child']);
});

test('logical submissions survive node reuse and child drill',()=>{
  const scene={roots:[1,1,2],structs:[,{refs:[]},{bbox:[0,0,1,1]}]};
  assert.deepEqual(submissions(scene,null,null),[[1,0],[1,1],[2,2]]);
  assert.deepEqual(submissions(scene,1,1),[[1,1]]);
  const path=[{owner:1,child:2}];
  const hit=occurrence(scene,{node:2,path,root:1,ordinal:'0'},1);
  assert.deepEqual(submissions(scene,hit.si,hit.root),[[2,1]]);
  paint({save(){},restore(){}},[{root:0}],null,null,hit.root);
});

test('timeout changes recording identity even when both Workers publish r2',async()=>{
  const call=guarded(()=>({terminate(){},postMessage({method,id}){
    if (method!=='stall') queueMicrotask(()=>this.onmessage({data:{id}}));
  }}),25);
  const session=new Wasm(call);
  session.update({revision:'2',view:'1'});
  const scene={layers:[],revision:'2',recordingId:session.recordingId};
  const r=Object.assign(Object.create(Renderer.prototype),{frame(){},scene,sel:{},lineHl:{},marks:[[1]],findings:[{}]});
  await assert.rejects(call('stall'),/timed out/);
  await call('resume');
  r.setScene({...scene,recordingId:session.recordingId},true);
  assert.deepEqual([r.sel,r.lineHl,r.marks,r.findings],[null,null,[],[]]);
});

test('delayed pick, exact, source and search cannot publish or retry after invalidation',async()=>{
  for (const op of ['pick','exact','source','search']) for (let which=0;which<4;which++) {
    const stamps=[1,1,1,1],current=guard(()=>stamps.slice());
    const session=new Session();
    session.update({revision:'2',view:'1'});
    let calls=0;
    session.control=async ticket=>{
      calls++;
      await Promise.resolve();
      return {...ticket,op:'reply',reason:'reduce'};
    };
    const pending=op==='search' ? searchPages(session,'app/x',[1,2],()=>assert.fail(),current) :
      session.query(op,{limit:4},current);
    stamps[which]++;
    assert.equal(await pending,undefined);
    assert.equal(calls,1);
  }
});

test('grant alias locks the draft and the successfully loaded module',async()=>{
  const evalConfig='cfg/eval-config.json',path='src/main.lyk';
  const input={evalConfig,files:{[path]:'', [evalConfig]:JSON.stringify({
    entry_root:'app',entry_file:'main.lyk',roots:{app:{path:'../src'},lib:{path:'.././src'}}})}};
  assert.ok(drafts(input).modules.find(m=>m.path===path).readonly);
  const modules=[{path,root:'app',file:'main.lyk',readonly:false}];
  const worker=new Wasm(async op=>op==='load'?{modules,entry:0}:op==='state'?{revision:'2',view:'1'}:new TextEncoder().encode('{}'));
  await worker.record(input);
  assert.equal(modules[0].readonly,true);
});

test('committed coverage follows scale, pan, device ratio and canvas resize',()=>{
  const committed={cx:10,cy:20,s:2,dpr:2,w:800,h:600};
  const frame={v:{cx:15,cy:15,s:4},W:440,H:340,dpr:1};
  assert.deepEqual(projection(committed,frame),[1,0,0,1,-200,-150]);
});

test('hiding selection layer clears element and parent even with another layer visible',()=>{
  const r=Object.assign(Object.create(Renderer.prototype),{frame(){},entryVis:[true,true],
    scene:{layers:[{ld:[1,0]},{ld:[2,0]}],structs:[
      {physical:new Map(),refs:[{s:1}]},
      {physical:new Map([[0,new Set(['1,0'])]]),refs:[],elements:[{ld:'1,0'}]}]},
    res:{layers:[{},{}],entries:[{selectable:true},{selectable:true}],
      passes:[0,1].map(entry=>({entry,shapes:true,layers:[entry]}))}});
  let cleared=0;
  r.onDeselect=()=>cleared++;
  for (const sel of [{si:1,el:'0',kind:'el'},{si:0,kind:'inst'}]) {
    r.setEntryVisible(0,true);
    r.select(sel);
    r.setEntryVisible(0,false);
    assert.equal(r.sel,null);
  }
  assert.equal(cleared,2);
});

test('search intervals merge per node without rounding large ordinals',()=>{
  const hits=[[1,5,8],[2,3,6],[1,1,5],[1,4,7],[1,'9007199254740993','9007199254740995']]
    .map(([node,first,end])=>({node,first,end}));
  assert.deepEqual(intervals(hits),new Map([[1,[[1n,8n],[9007199254740993n,9007199254740995n]]],[2,[[3n,6n]]]]));
});
