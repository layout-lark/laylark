import test from 'node:test';
import assert from 'node:assert/strict';
import {Recordings,recovery,converge,occurrence,reports,searchPages} from '../ui/workbench.js';
import {Renderer} from '../ui/render/renderer.js';
import {needsDouble} from '../ui/render/webgl.js';
import {Wasm,drafts} from '../ui/shells/wasm.js';
import {explorer} from '../ui/explorer.js';

test('wheel during replacement retries the same recording at the newest viewport',async()=>{
  let view=3,displayed=3;
  const pending={revision:4},calls=[];
  await converge(()=>displayed!==pending.revision,()=>view,async id=>{
    calls.push([pending.revision,id]);
    if (id===3) await Promise.resolve().then(()=>view++);
    if (id===view) displayed=pending.revision;
  });
  assert.deepEqual(calls,[[4,3],[4,4]]);
  assert.equal(displayed,4);
});

const pair={refs:[30,50].map((x,i)=>({ordinal:String(i),s:2,m:[1,0,0,1,x,0]})),physical:new Map()};
const contact={refs:[],physical:new Map([[0,new Set(['1,0'])]])};
const scene={revision:'4',displayRoot:null,structs:[,pair,contact],layers:[]};

test('forced coverage visits the drilled node once in local coordinates',async()=>{
  let request;
  const worker=new Wasm(async(op,c)=>{
    if (op==='request') request=c;
    return {control:{op:'tx_commit'}};
  });
  worker.info={roots:[1],nodes:[{node:2,pages:['p'],segment:'s',default_provenance:'d'}]};
  await worker.render({layer:[1,0]},scene,true);
  assert.deepEqual(request.pages.map(p=>p.offset),[['30','0'],['50','0']]);
  await worker.render({layer:[1,0]},{...scene,displayRoot:2},true);
  assert.equal(request.bitmap,true);
  assert.deepEqual(request.pages.map(p=>p.offset),[['0','0']]);
});
test('large span changes precision path before adjacent dbu collapse',()=>{
  const frame={v:{cx:20000000.5,cy:0.5,s:120},dpr:1,inst:new Map([[0,[[1,0,0,1,0,0]]]])};
  assert.equal(Math.fround(20000000),Math.fround(20000001));
  assert(needsDouble([{anchor:[0,0]}],frame));
  assert(!needsDouble([{anchor:[20000000,0]}],frame));
});
test('per-tab permissions lock editor, badge, input handler and Save',()=>{
  const element=()=>({style:{},dataset:{},focus(){},blur(){},setAttribute(){},add(item){this.append(item)},prepend(){},querySelector(){return element()},children:[],replaceChildren(){this.children=[];},append(...items){this.children.push(...items);},
    classList:{toggle(){}},setSelectionRange(){}});
  const nodes=Object.fromEntries('editor findStatus p2 workspace libraries external tree tabs editText permission policy save position issues counts'.split(' ').map(k=>[k,element()]));
  globalThis.Option=class{constructor(text){this.textContent=text}};
  globalThis.document={documentElement:{lang:'en'},querySelector:element,createElementNS:element,getElementById:k=>nodes[k],createElement:element,createDocumentFragment:element};
  const makeView=({state})=>{
    const v={state,scrollDOM:{scrollTop:0,scrollLeft:0},contentDOM:{blur(){}},focus(){},requestMeasure(){},
      setState(s){this.state=s;},
      dispatch(spec){
        const tr=this.state.update(spec);
        this.state=tr.state;
        if(tr.docChanged) this.lastDocChanged=true;
      }};
    return v;
  };
  let activated=0;
  const docks={activate(){activated++;},visible:()=>true,onLayout(){}};
  try {
    const editor=explorer(()=>assert.fail('read-only change'),docks,true,true,makeView);
    const files=['workspace','pdk'].map((root,i)=>({root,file:'main.lyk',text:'source',readonly:!!i}));
    editor.load(files,[],0);
    nodes.editText.onclick();
    assert(!nodes.save.disabled && !editor.isReadOnly());
    editor.jump(files[1]);
    assert(nodes.save.disabled && editor.isReadOnly());
    assert.match(nodes.tabs.children.at(-1).textContent,/pdk\/main/);
    assert.match(nodes.permission.textContent,/RO/);
    // CodeMirror EditorState.readOnly filters out user-initiated edits when read-only.
    editor.view.dispatch({changes:{from:0,insert:'x'},userEvent:'input.type'});
    assert.equal(editor.getText(),'source');
    // Single-clicking a file in Library stays in Library (never activates tab 2).
    nodes.libraries.children[0].children[0].onclick();
    assert.equal(activated,0);
    // Clicking the explicit open-in-source button activates tab 2.
    nodes.libraries.children[0].children[1].onclick({stopPropagation(){}});
    assert.equal(activated,1);
    editor.jump(files[0]);
    assert(!nodes.save.disabled && !editor.isReadOnly());
  } finally { delete globalThis.document;delete globalThis.Option; }
});
test('Worker locks mounted roots and honors explicit read-only modules',async()=>{
  const modules=[{root:'pdk'},{root:'app'},{root:'app',readonly:true}];
  const worker=new Wasm(async op=>op==='load'?{modules,entry:1}:op==='state'?{revision:'2',view:'1'}:new TextEncoder().encode('{}'));
  await worker.record({});
  assert.deepEqual(modules.map(m=>m.readonly),[true,false,true]);
});
test('incomplete search never replaces confirmed hits, including after pagination',async()=>{
  for (const page of [{status:'unavailable'},{status:'unavailable',reason:'reduce'},
    {status:'pending',pending:{}},{stage:'coarse',hits:[]}]) {
    const session={query:async(_,q)=>q.offset==='0'?{status:'hit',hits:[{}],next:'1'}:page};
    const result=await searchPages(session,'a/b',[1,2],()=>assert.fail('cleared highlights'));
    assert.equal(result,page);
  }
  let hits;
  await searchPages({query:async()=>({status:'unexecuted',hits:[],next:null})},'a/b',[1,2],r=>hits=r.hits);
  assert.deepEqual(hits,[]);
});
test('occurrence and source highlights persist only for compatible redraws',()=>{
  const hit={node:2,ordinal:'9',path:[{owner:1,child:2,element:'0'}]};
  const selection=occurrence(scene,hit,0,{dimensions:{min:['0','0'],max:['1','1']}});
  assert.deepEqual(selection.wb,[30,0,31,1]);
  const lineHl={structs:new Map(),refs:new Set()};
  const renderer=Object.assign(Object.create(Renderer.prototype),{scene,sel:selection,lineHl,release(){},load(){},frame(){}});
  renderer.setScene({...scene,tiles:[{}]},true);
  assert.equal(renderer.sel,selection);
  assert.equal(renderer.lineHl,lineHl);
  renderer.setScene({...scene,displayRoot:2},true);
  assert.equal(renderer.sel,null);
  assert.equal(renderer.lineHl,null);
});
test('inspection views include revision, mounts, masters, status and warning counts',()=>{
  const data=reports({manifest:{schema:'manifest',masters:['<script>']},
    evidence:{schema:'evidence',source_inputs:{roots:['library']}},
    report:{status:'ok',diagnostics:[],warnings:{int_from_num:{items:[{}]}}}},'42');
  assert.deepEqual(data.manifest.mounts,['library']);
  assert.equal(data.manifest.revision,'42');
  assert.equal(data.manifest.masters[0],'<script>');
  assert.equal(data.evidence.status,'ok');
  assert.equal(data.evidence.warnings.int_from_num,1);
});

test('failed E.5 loads leave the primary entry and helpers editable',()=>{
  const config={entry_root:'app',entry_file:'main.lyk',roots:{
    app:{path:'.',mounts:{pdk:'library'}},library:{path:'./lib'}}};
  const evalConfig='folder/eval-config.json';
  const files={[evalConfig]:JSON.stringify(config),'folder/main.lyk':'bad !',
    'folder/helper.lyk':'','folder/lib/main.lyk':''};
  const {modules,entry}=drafts({files,evalConfig});
  assert.equal(modules[entry].text,'bad !');
  assert.deepEqual(modules.map(m=>m.readonly),[true,false,false,true]);
  assert(drafts({files,evalConfig,readonly:true}).modules.every(m=>m.readonly));
});

test('bitmap source overlay projects confirmed ordinal extents into each instance',()=>{
  const boxes=[];
  const ctx={setTransform(){},setLineDash(){},strokeRect(...b){boxes.push(b);}};
  const renderer=Object.assign(Object.create(Renderer.prototype),{ctx,root:null,
    vis:[true],marks:[],lineHl:{structs:new Map([[2,new Set(['0'])]])},
    scene:{displayRoot:null,tiles:[{l:0}],layers:[{ld:[2,0]}],
      structs:[,,{elements:[{ld:'2,0',bbox:[0,0,1,1]}]}]}});
  renderer.drawOverlay({dpr:1,v:{cx:40,cy:0,s:10},W:400,H:100,
    inst:new Map([[2,pair.refs.map(r=>r.m)]]),texts:[],refBoxes:[]});
  assert.deepEqual(boxes,[[100,40,10,10],[300,40,10,10]]);
});

test('clearing a pick also removes the path used by Enter',()=>{
  const renderer=Object.assign(Object.create(Renderer.prototype),{frame(){}});
  const hit={node:2,ordinal:'9',path:[{owner:1,child:2,element:'0'}]};
  renderer.select(occurrence(scene,hit,0));
  assert.equal(renderer.sel.path[0].child,2);
  renderer.select(null);
  assert.equal(renderer.sel?.path?.[0],undefined);
});

test('display failures provide actionable guidance and keep other errors intact',()=>{
  for (const msg of ['Reduce','Control exceeds 64 KiB','Transformed coverage unavailable','control · HTTP 503'])
    assert.match(recovery(Error(msg)),/smaller design.*simplify instance transforms/);
  assert.equal(recovery(Error('bad syntax')),'bad syntax');
});

test('native polling consumes a reduced generation once and resumes on replacement',async()=>{
  const recordings=new Recordings(),calls=[];
  for (const generation of ['1','2','2','2','2','3']) {
    const status={generation};
    if (!recordings.changed(status)) continue;
    const draw=recordings.display(status,async()=>{
      calls.push(generation);
      if (generation==='2') throw Error('Reduce');
    });
    if (generation==='2') await assert.rejects(draw,/Reduce/);
    else await draw;
  }
  assert.deepEqual(calls,['1','2','3']);
});

test('Wasm.render forwards composed D4 transforms and blocks tiles on degraded local fallback',async()=>{
  let sent;
  let txTarget='vectors';
  const worker=new Wasm(async(op,c)=>{
    if (op==='artifact') return new Uint8Array();
    if (op==='request') {
      sent=c;
      return {control:{op:'tx_begin',target:txTarget}};
    }
    return {control:{op:'tx_commit'}};
  });
  const leaf={refs:[],physical:new Map([[0,new Set(['1,0'])]])};
  const d4Scene={
    revision:'5',
    displayRoot:null,
    structs:[,{
      refs:[
        {s:2,strans:0,magExact:1n,angleExact:90n,origin:[10,20]},
        {s:2,strans:0x8000,magExact:1n,angleExact:180n,cols:2,rows:1,arefPoints:[[0,0],[20,0],[0,10]]}
      ],
      physical:new Map()
    },leaf],
    layers:[]
  };
  worker.info={roots:[1],nodes:[{node:1,pages:[],segment:'s1',default_provenance:'d1'},{node:2,pages:['p2'],segment:'s2',default_provenance:'d2'}]};
  txTarget='tiles';
  await worker.render({layer:[1,0]},d4Scene,true);
  assert.equal(sent.bitmap,true);
  assert.deepEqual(sent.pages.map(p=>[p.offset,p.transform]),[
    [['10','20'],[0,-1,1,0]],
    [['0','0'],[-1,0,0,1]],
    [['10','0'],[-1,0,0,1]]
  ]);

  // Over-256-page D4 scene in vector mode degrades to local pages: vectors pass, tiles reject with Reduce instance count.
  const hugeScene={
    revision:'6',
    displayRoot:null,
    structs:[,{refs:[{s:2,strans:0,magExact:1n,angleExact:90n,cols:17,rows:16,arefPoints:[[0,0],[170,0],[0,160]]}],physical:new Map()},leaf],
    layers:[]
  };
  txTarget='vectors';
  await worker.render({layer:[1,0]},hugeScene,false);
  assert.equal(sent.pages.length,1);
  assert.equal('transform' in sent.pages[0],false);
  txTarget='tiles';
  await assert.rejects(()=>worker.render({layer:[1,0]},hugeScene,false),/Reduce instance count/);

  // Non-D4 scene in vector mode degrades to local pages: vectors pass, tiles reject with Transformed coverage unavailable.
  const scaledScene={
    revision:'7',
    displayRoot:null,
    structs:[,{refs:[{s:2,strans:0,magExact:2n,angleExact:0n,origin:[0,0]}],physical:new Map()},leaf],
    layers:[]
  };
  txTarget='vectors';
  await worker.render({layer:[1,0]},scaledScene,false);
  txTarget='tiles';
  await assert.rejects(()=>worker.render({layer:[1,0]},scaledScene,false),/Transformed coverage unavailable/);
});
