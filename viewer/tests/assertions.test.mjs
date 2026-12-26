import test from 'node:test';
import assert from 'node:assert/strict';
import {level,partial,region,counts,paint} from '../ui/assertions.js';
import {pickRequest} from '../ui/workbench.js';
import {Serve} from '../ui/shells/serve.js';
import {Wasm} from '../ui/shells/wasm.js';
import {parentOrigin,receive,validate} from '../ui/shells/embed.js';

test('depth is exact across native JSON and Worker control',async()=>{
  for (const bad of ['01','-1',' 1','1e3','18446744073709551616',1]) assert.throws(()=>level(bad));
  const depth='18446744073709551615';
  const native=new Serve((url,{body})=>{
    assert.equal(url,'/check');
    assert.equal(body,'{"root":"root:0","level":'+depth+'}');
    return new Response('{"check_level":'+depth+'}');
  });
  assert.equal((await native.check('root:0',level(depth))).check_level,depth);
  const calls=[];
  const worker=new Wasm(async(...args)=>{calls.push(args);return new TextEncoder().encode('{}');});
  await worker.check();
  await worker.check(undefined,level('full'));
  await worker.check('root:1',level(depth));
  assert.deepEqual(calls,[['check'],['checkAll','full'],['checkWith','root:1',{depth}]]);
});

test('partial coverage survives mixed findings and unknown skip counts',()=>{
  const top={completed:true,summary:{skipped_subcell_assertions:0,unvisited_instances:0,
    state_counts:{unchecked:0}},instances:[]};
  assert.equal(partial(top),false);
  assert(partial({...top,completed:false}));
  assert(partial({...top,instances:[{unchecked_scope:{reason:'quota'}}]}));
  top.summary.skipped_subcell_assertions='unknown';
  assert(partial(top));
});

test('exact contour and hole projection, unit-local waiver and locationless findings',()=>{
  const q={num:'-3',den:'2'},p={num:'1',den:'3'},dbu={num:'1',den:'1000'};
  const unit={bbox:[q,q,p,p],geometry:{contours:[{outer:[[q,p]],holes:[[[p,q]]]}]},waived_by:['a']};
  const m=region(unit,dbu,7);
  assert.deepEqual(m.rings,[[[-1500,1000/3]],[[1000/3,-1500]]]);
  assert.equal(m.root,7);
  assert.equal(m.waived,true);
  assert.equal(region({bbox:null},dbu,7),null);
});

test('embed requires one exact origin, parent, token and bounded UTF-8 JSON',()=>{
  const parent={},origin='https://host.test';
  for (const query of ['','origin=*','origin=null','origin=file:///','origin=bad',
    'origin=https://host.test/','origin=https://user@host.test','origin='+origin+'&origin='+origin])
    assert.throws(()=>parentOrigin(new URLSearchParams(query)));
  assert.equal(parentOrigin(new URLSearchParams({origin})),origin);
  const msg={type:'fit',token:'abc'},event={origin,source:parent,data:JSON.stringify(msg)};
  assert.deepEqual(receive(event,parent,origin,'abc'),msg);
  for (const patch of [{origin:'null'},{source:{}},{data:msg},{data:'{'},{data:null},
    {data:JSON.stringify({...msg,token:'def'})},{data:JSON.stringify({...msg,data:'界'.repeat(1500000)})}])
    assert.equal(receive({...event,...patch},parent,origin,'abc'),undefined);
});

test('segments keep endpoint order and points use crosshairs instead of bounding rectangles',()=>{
  const a={num:'1',den:'2'},b={num:'2',den:'1'},dbu={num:'1',den:'1000'};
  const shape=geometry=>region({bbox:[a,a,b,b],geometry},dbu,1);
  const segment=shape({kind:'segment',p:[a,b],q:[b,a]});
  const point=shape({kind:'point',p:[a,b]});
  assert.deepEqual(segment.segment,[[500,2000],[2000,500]]);
  assert.deepEqual(point.point,[500,2000]);
  const lines=[],dashes=[];
  const ctx={save(){},restore(){},beginPath(){},stroke(){},fillRect(){},strokeRect(){},
    setLineDash(d){dashes.push(d);},moveTo(...p){lines.push(p);},lineTo(...p){lines.push(p);}};
  paint(ctx,[segment,point],x=>x/10,y=>-y/10,1);
  assert.deepEqual(lines,[[50,-200],[200,-50],[44,-200],[56,-200],[50,-206],[50,-194]]);
  const box=shape(null);
  paint(ctx,[box,{...box,waived:true}],x=>x,y=>y,1);
  // Both outlines leave a common gap for the underlying highlight.
  assert.deepEqual(dashes.slice(-2),[[7,11],[0,9,5,4]]);
});

test('abort summaries distinguish absent counts from zero',()=>{
  const text=counts({state_counts:{satisfied:0},unvisited_instances:null});
  assert.match(text,/satisfied 0/);
  assert.match(text,/unvisited unknown · unexecuted statements unknown/);
  assert.doesNotMatch(text,/undefined|null/);
});

test('invalid options cannot silently invoke the default iframe check',()=>{
  for (const data of [42,[],null,'full',{check_level:'full',top:'root:1'},{level:1},
    {root:null},{level:'01'},{root:'root:01'},{level:'full',extra:true}])
    assert.throws(()=>validate('check',data));
  for (const data of [undefined,{}, {level:'0'}, {root:'root:1',level:'full'}]) validate('check',data);
  for (const type of ['view','layer','fit','load','select','highlight']) {
    for (const data of [[],null,42,{unexpected:true}]) assert.throws(()=>validate(type,data));
  }
  assert.throws(()=>validate('load',{source:'',files:{}}));
});

test('exact dbu picks miss the unit box at both zoom levels',()=>{
  const box=[1001,400,1002,600];
  for (const s of [0.125,0.15]) {
    const renderer={scene:{layers:[{ld:[1,0]}]},vis:[true],view:{cx:500,cy:500,s}};
    const request=pickRequest(renderer,box);
    assert.deepEqual(request.window,['1001','400','1002','600']);
    assert(BigInt(request.window[0])>1000n);
  }
});

test('a pick with all layers hidden clears the host selection',()=>{
  const events=[],channel={emit:(...args)=>events.push(args)};
  const renderer={scene:{layers:[{ld:[1,0]}]},vis:[true]};
  const box=[450,450,550,550];
  assert.deepEqual(pickRequest(renderer,box,channel).layers,[[1,0]]);
  renderer.vis[0]=false;
  assert.equal(pickRequest(renderer,box,channel),null);
  assert.deepEqual(events,[['selection',null]]);
});

test('select and highlight reject inverted bounds but accept points',()=>{
  for (const type of ['select','highlight']) {
    validate(type,{box:[0,0,0,0]});
    for (const box of [[1,0,0,1],[0,1,1,0]]) assert.throws(()=>validate(type,{box}),/ordered/);
  }
});
