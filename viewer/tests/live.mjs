import {mkdtempSync,writeFileSync,rmSync,readdirSync,readFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {sample} from '../ui/shells/wasm.js';
import {digest} from '../ui/render/digest.js';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import assert from 'node:assert/strict';
import {Serve} from '../ui/shells/serve.js';
import {viewport} from '../ui/shells/session.js';
import {inventory,assemble} from '../ui/render/scene.js';
import {hitLabel,placementStep} from '../ui/render/panels.js';
import {queryGuards} from '../ui/workbench.js';

async function verifyInspector(shell,snapshot) {
  const scene=inventory(snapshot);
  const {action,capture}=queryGuards(()=>[shell.recordingId],()=>shell.stamp.view);
  const initial=capture(),hits=[];
  for (const [root,node] of scene.roots.entries()) {
    const pick=await shell.query('pick',{root:node,window:['500','500','500','500'],
      layers:[[1,0]],mode:'through',limit:64,max_depth:64,path_scratch:'1048576'},initial);
    for (const {node,ordinal,path} of pick.hits) hits.push({node,ordinal,path,root,tier:'default'});
  }
  assert.equal(hits.length,2);
  const owner=scene.roots[0], ref=scene.structs[owner].refs[0];
  const path=[placementStep(owner,ref)];
  const picked=await shell.query('pick',{root:owner,window:['5500','500','5500','500'],
    layers:[[1,0]],mode:'through',limit:64,max_depth:64,path_scratch:'1048576'},initial);
  assert.deepEqual(path,picked.hits[0].path);
  const lookup={node:ref.s,ordinal:'0',path,root:0,tier:'default'};
  const child=await shell.query('source',lookup,initial);
  assert.equal(child.trace[0].source.line,10);
  const cell=scene.structs[ref.s];
  assert((await shell.replay({node:ref.s,segment:cell.segment,default_provenance:digest(cell.origins),
    cold:child.cold,start:'0',end:'1'})).length>0);
  assert.equal((await shell.query('source',{...lookup,tier:'complete'},initial)).status,'ok');
  console.log('Hierarchy matches picker path, child line 10 and replay verified');
  const first=await shell.query('source',hits[0],initial);
  const {node,ordinal}=hits[0],{segment,origins}=scene.structs[node];
  const source=action(()=>first.trace[0].source.line);
  const replay=action(()=>shell.replay({node,segment,default_provenance:digest(origins),
    cold:first.cold,start:ordinal,end:String(BigInt(ordinal)+1n)}));
  const second=action(current=>shell.query('source',hits[1],current));
  await shell.view(viewport(1024,768,3000,500,7));
  assert.equal(initial(),false);
  assert.equal(source(),16);
  assert.ok((await replay()).length>0);
  assert.equal((await second()).trace[0].source.line,10);
  console.log('Retained both contracts.lyk hits and replay across viewport change');
}

export async function verify(s,snap) {
  const scene=inventory(snap);
  console.log(scene.roots.length,'roots,',scene.layers.length,'layers');
  scene.ids=snap.manifest.logical_roots.map(r=>r.logical_root_id);
  const root=scene.roots[0], exact=await s.query('exact',{node:root});
  assert.equal(exact.status,'ok');
  const window=Array.isArray(exact.structure.spatial_bounds)?exact.structure.spatial_bounds:['-1000000','-1000000','1000000','1000000'];
  const v=viewport();
  await s.view(v);
  const sets=[];
  for (const {ld} of scene.layers) sets.push(await s.display(ld,v.device_box,scene));
  assemble(scene,sets);
  console.log(sets.map(t=>[t.begin.target,t.blocks.length]));
  assert(sets.some(t=>t.blocks.length));
  const level=await s.query('pick',{root,window,layers:scene.layers.map(l=>l.ld),mode:'level',limit:16,max_depth:32,path_scratch:'1048576'});
  for (const h of level.hits) if (h.kind==='inst') assert.equal(scene.structs[root].refs.find(r=>r.ordinal===h.path[0].element).s,h.node);
  const pick=await s.query('pick',{root,window,layers:scene.layers.map(l=>l.ld),mode:'through',limit:16,max_depth:32,path_scratch:'1048576'});
  assert.equal(pick.stage,'exact');
  for(const [mode,result] of [['level',level],['through',pick]]) for(const h of result.hits){
    const label=hitLabel(scene,{...h,root:0},mode);
    assert(label.includes(scene.ids[0]));
    if(mode==='through')assert(label.includes(h.layers[0].join('/')));
    if(h.kind==='inst')assert(label.includes(scene.structs[h.node].name));
  }
  const {node,ordinal,path}=pick.hits.sort((a,b)=>a.node-b.node).find(h=>h.ordinal!==null && scene.structs[h.node].origins);
  const source=await s.query('source',{root:0,path,node,ordinal,tier:'default'});
  assert.equal(source.status,'ok');
  const {segment,origins}=scene.structs[node];
  const interval={node,segment,default_provenance:digest(origins),cold:source.cold,start:ordinal,end:String(BigInt(ordinal)+1n)};
  assert((await s.replay(interval)).length>0);
  const {root:r,file,line}=source.trace[0].source;
  const search=await s.query('search',{file:r+'/'+file,lines:[line,line+1],limit:16,offset:'0',tier:'default'});
  assert.equal(search.status,'hit');
  assert.equal((await s.query('exact',{node,ordinal})).status,'ok');
  console.log('pick source search exact OK',file,line);
}

const temp=mkdtempSync(join(tmpdir(),'laylark-view-'));
const file=join(temp,'main.lyk');
writeFileSync(file,sample);
try {
  const fixture='viewer/tests/fixtures/contracts.lyk';
  for (const args of [[file],[fixture],...process.env.TOA?[['--config',process.env.TOA]]:[]]) {
    const child=spawn(process.env.LAYLARK,['serve','--ui-dir','viewer/ui',...args],{stdio:['ignore','pipe','inherit']});
    try {
      const {value:url}=await createInterface({input:child.stdout})[Symbol.asyncIterator]().next();
      const {origin,hash}=new URL(url);
      const assets=['/',...readdirSync('viewer/ui',{recursive:true})
        .filter(p=>/\.(js|json|css|svg|html)$/.test(p)).map(p=>'/assets/'+p.replaceAll('\\','/'))];
      for (const path of assets) {
        const response=await fetch(origin+path);
        assert.equal(response.status,200,path);
        assert.match(response.headers.get('content-security-policy'),/default-src 'none'/);
        await response.arrayBuffer();
      }
      console.log(assets.length,'GETs 200 with CSP');
      const s=new Serve((path,opt)=>fetch(origin+path,{...opt,headers:{...opt.headers,Origin:origin}}));
      await s.start(hash.slice(1));
      const snap=await s.snapshot();
      for (const [i,m] of snap.load.modules.entries()) {
        const frozen=await s.file(m);
        assert.equal(typeof frozen.text,'string');
        if (i!==snap.load.entry) assert.equal(frozen.readonly,true);
      }
      if (args[0]===fixture) await verifyInspector(s,snap);
      else await verify(s,snap);
      if (args[0]===file) {
        await assert.rejects(s.save('0'.repeat(64),sample),{status:409});
        const saved=await s.save(snap.status.base,sample+'# saved\n');
        assert.notEqual(saved.saved,snap.status.base);
        assert.equal(readFileSync(file,'utf8'),sample+'# saved\n');
        for(let i=0;i<20 && !(await s.status()).invalidation;i++) await new Promise(r=>setTimeout(r,100));
        const next=await s.snapshot();
        assert.equal(next.status.invalidation.revision,'2');
        await verify(s,next);
      }
      await s.shutdown();
    } finally { child.kill(); }
  }

} finally { rmSync(temp,{recursive:true,force:true}); }

if(process.env.LAYLARK_WASM) {
  const {Wasm,project}=await import('../ui/shells/wasm.js');
  const {createWorkerRuntime}=await import('../../packages/runtime/index.js');
  const r=await createWorkerRuntime(readFileSync(process.env.LAYLARK_WASM));
  try {
    const shell=new Wasm((method,...args)=>r[method](...args));
    const snap=await shell.record(project({'main.lyk':sample}));
    console.log(snap.load.modules.map(m=>[m.path,m.root]));
    await verify(shell,snap);
    const layers=inventory(snap);
    const begin={...shell.ticket(),op:'tx_begin',layer:[1,0],covered_box:viewport().device_box,
      step:1,target:'vectors',kinds:15,expected:null};
    begin.tx_id=begin.request;
    const {publish}=await import('../ui/render/lldb.js');
    const tiles=publish(await shell.render(begin,layers,true),begin,()=>true);
    assert(tiles.blocks.some(b=>b.family===1));
    console.log('Worker bitmap',tiles.blocks.length);
    const config={schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',entry_file:'main.lyk',
      roots:{app:{path:'app',mounts:{pdk:'lib'}},lib:{path:'lib'}}};
    const loaded=await shell.record(project({
      'folder/eval-config.json':JSON.stringify(config),
      'folder/app/main.lyk':sample.replace('METAL = layer(1, 0)','load("@pdk/main.lyk", "METAL")'),
      'folder/lib/main.lyk':'from __future__ import laylark_0_2\nMETAL = layer(1, 0)\n'
    }));
    assert.deepEqual(loaded.load.modules.map(m=>m.root),['lib','app']);
    assert.deepEqual(loaded.load.modules.map(m=>m.readonly),[true,false]);
    await verify(shell,loaded);
    const contracts=readFileSync(new URL('./fixtures/contracts.lyk',import.meta.url),'utf8');
    const cSnap=await shell.record(project({'main.lyk':contracts}));
    await verifyInspector(shell,cSnap);
    // Verify stop_depth + level picking in Worker Wasm against freshly built laylark_wasm.wasm.
    const cScene=inventory(cSnap);
    const cRoot=cScene.roots[0];
    const pDepth0=await shell.query('pick',{root:cRoot,window:['500','500','500','500'],
      layers:[[1,0]],mode:'level',stop_depth:0,limit:16,max_depth:64,path_scratch:'1048576'});
    assert.equal(pDepth0.stage,'exact');
    assert.ok(pDepth0.hits.some(h=>h.kind==='inst' && h.path.length===0));
    const pDepth1=await shell.query('pick',{root:cRoot,window:['5500','500','5500','500'],
      layers:[[1,0]],mode:'level',stop_depth:1,limit:16,max_depth:64,path_scratch:'1048576'});
    assert.equal(pDepth1.stage,'exact');
    assert.ok(pDepth1.hits.some(h=>h.kind==='inst' && h.path.length===1));

    // Verify D4 rotated/mirrored SREF + AREF bitmap coverage in Worker Wasm.
    const d4Lyk=`from __future__ import laylark_0_2
M1 = layer(1, 0)
V1 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="LShape", tech=T)
def lshape():
    place(box((0, 0), (4, 1)), layer=M1)
    place(box((0, 0), (1, 3)), layer=M1)
    place(box((3, 0.2), (3.8, 0.8)), layer=V1)
@cell(name="Quad", tech=T)
def quad():
    place(lshape(), x=0, y=0, orient="R0")
    place(lshape(), x=8, y=0, orient="R90")
    place(lshape(), x=0, y=-6, orient="MX")
    place(lshape(), x=8, y=-6, orient="MYR90")
@cell(name="Top", tech=T)
def top():
    place(quad(), x=0, y=0, orient="R90")
    place(lshape(), x=16, y=0, orient="MY", cols=2, rows=2, col_step=(6, 0), row_step=(0, 5))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
`;
    const d4Snap=await shell.record(project({'main.lyk':d4Lyk}));
    const d4Scene=inventory(d4Snap);
    await shell.view(viewport(1024,768,5000,2000,40));
    const d4Begin={...shell.ticket(),op:'tx_begin',layer:[1,0],covered_box:viewport().device_box,
      step:1,target:'tiles',plane_mask:63,expected:null};
    d4Begin.tx_id=d4Begin.request;
    const d4Tiles=publish(await shell.render(d4Begin,d4Scene,true),d4Begin,()=>true);
    assert(d4Tiles.blocks.some(b=>b.family===1),'Expected real coverage tiles for D4 rotated/mirrored SREF/AREF');
    console.log('Worker D4 rotated/mirrored bitmap',d4Tiles.blocks.length);

    // Non-D4 (angle=45) renders cleanly in vectors and rejects bitmap with Transformed coverage unavailable.
    const rot45Lyk=d4Lyk.replace('place(quad(), x=0, y=0, orient="R90")','place(lshape(), x=0, y=0, angle=45)')
      .replace('    place(lshape(), x=16, y=0, orient="MY", cols=2, rows=2, col_step=(6, 0), row_step=(0, 5))\n','');
    const rot45Snap=await shell.record(project({'main.lyk':rot45Lyk}));
    const rot45Scene=inventory(rot45Snap);
    await shell.view(viewport(1024,768,0,0,20));
    const vec45=await shell.display([1,0],viewport().device_box,rot45Scene);
    assert(vec45.blocks.length>0);
    await assert.rejects(()=>shell.render({...shell.ticket(),tx_id:'999',op:'tx_begin',layer:[1,0],
      covered_box:viewport().device_box,step:1,target:'tiles',plane_mask:63,expected:null},rot45Scene,true),
      /Transformed coverage unavailable/);

    // Verify 64 KiB control limit & 256-page cap across 13x16, 14x16, 16x16, and 17x16 rotated AREFs:
    // 13x16 succeeds in both vector and bitmap; 14x16/16x16/17x16 succeed in vectors via deduplicated local
    // pages (no Control exceeds 64 KiB) and reject explicit bitmap cleanly with Reduce instance count.
    for (const cols of [13,14,16,17]) {
      const arrLyk=`from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="Unit", tech=T)
def unit():
    place(box((0, 0), (1, 2)), layer=M1)
@cell(name="Arr", tech=T)
def arr():
    place(unit(), x=0, y=0, orient="R90", cols=${cols}, rows=16, col_step=(3, 0), row_step=(0, 3))
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(arr())
`;
      const arrSnap=await shell.record(project({'main.lyk':arrLyk}));
      const arrScene=inventory(arrSnap);
      await shell.view(viewport(1024,768,25000,25000,100));
      const vecArr=await shell.display([1,0],viewport().device_box,arrScene);
      assert(vecArr.blocks.length>0,`Expected vectors for ${cols}x16`);
      const bmpBegin={...shell.ticket(),op:'tx_begin',layer:[1,0],covered_box:viewport().device_box,
        step:1,target:'tiles',plane_mask:63,expected:null};
      bmpBegin.tx_id=bmpBegin.request;
      if (cols===13) {
        const bmp13=publish(await shell.render(bmpBegin,arrScene,true),bmpBegin,()=>true);
        assert(bmp13.blocks.some(b=>b.family===1),'Expected real coverage tiles for 13x16');
      } else {
        await assert.rejects(()=>shell.render(bmpBegin,arrScene,true),/Reduce instance count/);
      }
    }

    // Verify abs_angle=True under R90, mirrored MX, and multi-level nesting: exact Fit bbox & non-zero bitmap tiles.
    const absLyk=`from __future__ import laylark_0_2
M1 = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="Leaf", tech=T)
def leaf():
    place(box((10, 0), (14, 1)), layer=M1)
@cell(name="MidAbs0", tech=T)
def mid_abs0():
    place(leaf(), x=0, y=0, angle=0, abs_angle=True)
@cell(name="MidAbs90", tech=T)
def mid_abs90():
    place(leaf(), x=0, y=0, angle=90, abs_angle=True)
@cell(name="Top", tech=T)
def top():
    place(mid_abs0(), x=0, y=0, orient="R90")
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top())
`;
    const absSnap=await shell.record(project({'main.lyk':absLyk}));
    const absScene=inventory(absSnap);
    const absBox=absScene.structs[absScene.roots[0]].bbox;
    assert.deepEqual(absBox,[10000,0,14000,1000]);
    await shell.view(viewport(1024,768,(absBox[0]+absBox[2])/2,(absBox[1]+absBox[3])/2,10));
    const absBegin={...shell.ticket(),op:'tx_begin',layer:[1,0],covered_box:viewport().device_box,
      step:1,target:'tiles',plane_mask:63,expected:null};
    absBegin.tx_id=absBegin.request;
    const absTiles=publish(await shell.render(absBegin,absScene,true),absBegin,()=>true);
    assert(absTiles.blocks.some(b=>b.family===1),'Expected non-zero bitmap tiles on fitted abs_angle=True design');
    const absMirSnap=await shell.record(project({'main.lyk':absLyk.replace('place(mid_abs0(), x=0, y=0, orient="R90")','place(mid_abs90(), x=0, y=6, orient="MX")')}));
    const absMirScene=inventory(absMirSnap);
    const absMirBox=absMirScene.structs[absMirScene.roots[0]].bbox;
    assert.deepEqual(absMirBox,[0,16000,1000,20000]);
    await shell.view(viewport(1024,768,(absMirBox[0]+absMirBox[2])/2,(absMirBox[1]+absMirBox[3])/2,10));
    const absMirBegin={...shell.ticket(),op:'tx_begin',layer:[1,0],covered_box:viewport().device_box,
      step:1,target:'tiles',plane_mask:63,expected:null};
    absMirBegin.tx_id=absMirBegin.request;
    const absMirTiles=publish(await shell.render(absMirBegin,absMirScene,true),absMirBegin,()=>true);
    assert(absMirTiles.blocks.some(b=>b.family===1),'Expected non-zero bitmap tiles on mirrored abs_angle=True design');
    console.log('Worker 13x16/14x16/16x16/17x16 64 KiB guard, abs_angle Fit/bitmap, non-D4 and stop_depth verified');
  } finally { await r.close(); }
}
