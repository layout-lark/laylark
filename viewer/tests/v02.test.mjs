import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {decode,publish,records} from '../ui/render/lldb.js';
import {digest} from '../ui/render/digest.js';
import {groups,logical,diagnostics} from '../ui/explorer.js';
import {highlight} from '../ui/syntax.js';
import {Serve,consumeLaunch} from '../ui/shells/serve.js';
import {Wasm,guarded,project} from '../ui/shells/wasm.js';
import {Session,viewport} from '../ui/shells/session.js';
import {resolve} from '../ui/styles/resolve.js';

const key={revision:'1',view:'2',request:'3',tx_id:'4',layer:[1,0],group:0,
  covered_box:['0','0','16','16'],step:1,target:'vectors',kinds:15,expected:null};
function block(kind=0,encoding=null,data=[]) {
  const width=[4,6,4,2][kind], tile=encoding!==null;
  const b=Buffer.alloc(56+data.length+(tile?0:8+width*4));
  b.write('LLDB'); b.writeUInt32LE(1,4); b.writeBigUInt64LE(1n,8); b.writeBigUInt64LE(2n,16);
  b[24]=1;b.writeUInt32LE(b.length-56,32);b[36]=+tile;b[37]=kind;b[38]=encoding??0;
  if (tile) {b[48]=9;b[50]=1;b[52]=1;}
  else {
    b[40]=1;b[48]=1;b.writeBigUInt64LE(2n**63n+5n,56);
    b.writeInt32LE(-1234,64);
  }
  b.set(data,b.length-data.length);
  return b;
}
const tx=(key,b=block())=>[
  {control:{...key,op:'tx_begin'}},
  {control:{...key,op:'frame',sequence:'0'},binary:b},
  {control:{...key,op:'tx_commit',complete:true,count:'1'}}
];
test('all four vector columns preserve ordinals, signed dbu and logical bytes',()=>{
  for (let i=0;i<4;i++) {
    const v=decode(block(i,null,i===3?[2,0,255]:[]));
    assert.equal(v.ordinals[0],'9223372036854775813');
    assert.equal(v.xy[0],-1234);
    if (i===3) assert.deepEqual([...v.labels[0]],[0,255]);
  }
  for (const i of [0,4,32,38,39,52]) {
    const b=block(); b[i]^=1;assert.throws(()=>decode(b));
  }
  assert.throws(()=>decode(block(3,null,[128,0])));
});
test('coverage full, raw and runs reject padding, empty planes and invalid lengths',()=>{
  for (let i=0;i<=8;i++) assert.equal(decode(block(i,0)).kind,i);
  assert.deepEqual([...decode(block(0,1,[0,1])).data],[0,1]);
  assert.deepEqual(decode(block(1,2,[2,5])).data,Uint8Array.of(2,5));
  for (const b of [block(9,0),block(1,1,[0,2]),block(1,1,[0,0]),block(1,2,[2,8]),
    block(0,2,[0,0]),block(0,0,[1])]) assert.throws(()=>decode(b));
});
test('truncation, wrong keys, duplicate tiles and stale commits never publish',()=>{
  assert.equal(publish(tx(key),key,()=>true).blocks.length,1);
  assert.throws(()=>publish(tx(key),key,()=>false));
  assert.throws(()=>publish(tx(key).slice(0,2),key,()=>true));
  for (const changes of [{sequence:'1'},{view:'3'},{request:'03'},{tx_id:'6'}]) {
    const a=tx(key);Object.assign(a[1].control,changes);assert.throws(()=>publish(a,key,()=>true));
  }
  const k={...key,target:'tiles',plane_mask:63},a=tx(k,block(1,0));
  assert.equal(publish(a,k,()=>true).blocks.length,1);
  a.splice(2,0,{control:{...a[1].control,sequence:'1'},binary:a[1].binary});
  a[3].control.count='2';
  assert.throws(()=>publish(a,k,()=>true));
});
test('native record framing rejects nonzero alignment and short reads',()=>{
  const b=Buffer.alloc(16);b[0]=2;b.write('{}',8);
  assert.equal([...records(b)].length,1);
  assert.throws(()=>[...records(b.subarray(0,15))]);
  b[15]=1;assert.throws(()=>[...records(b)]);
});
test('launch is consumed immediately and only ordinary file keys go on wire',async()=>{
  let history;
  const token='f'.repeat(64),session='e'.repeat(64);
  const key=consumeLaunch({hash:'#'+token,pathname:'/',search:''},{replaceState(...a){history=a;}});
  assert.deepEqual(history,[null,'','/']);
  const s=new Serve(async(path,options)=>{
    assert.equal(options.credentials,'omit');
    assert.equal(options.headers.Authorization,'Bearer '+(path==='/exchange'?token:session));
    if (path==='/exchange') assert.equal(options.body,undefined);
    if (path==='/file') assert.deepEqual(JSON.parse(options.body),{root:'a',file:'b'});
    if (path==='/save') return new Response('',{status:409});
    return Response.json({key:session,revision:'1',view:'1'});
  });
  await s.start(key);await s.file({root:'a',file:'b',path:'no'});
  await assert.rejects(s.save('base','text'),{status:409});
  assert(!JSON.stringify(s).includes(session));
});
test('queries and display share IDs, handle reduce and preserve pending',async()=>{
  const s=new Session();s.update(key);
  const ids=[];
  s.render=async k=>{ids.push(k.request);return tx(k);};
  s.control=async c=>{
    ids.push(c.request);
    return {...c,op:'reply',...c.limit>1?{reason:'reduce',status:'unavailable'}:{status:'pending'}};
  };
  await s.display(key.layer,key.covered_box);
  assert.equal((await s.query('pick',{limit:2})).status,'pending');
  assert.deepEqual(ids,['1','2','3']);
  s.control=async c=>({...c,view:'5',op:'reply'});
  await assert.rejects(s.query('exact',{node:1}),/Stale/);
});
test('watchdog discards a blocked worker and starts a fresh owner',async()=>{
  let starts=0,kills=0;
  const call=guarded(()=>({terminate(){kills++;},postMessage({id,method}){
    if (method==='start') starts++;
    if (method!=='hang') queueMicrotask(()=>this.onmessage({data:{id,value:42}}));
  }}),20);
  await assert.rejects(call('hang'),/timed out/);
  assert.equal(await call('state'),42);
  assert.deepEqual([starts,kills],[2,1]);
});
test('wasm projects use cache, logical paths and no HTTP transport',async()=>{
  const files={'p/eval-config.json':'{}','p/main.lyk':''};
  assert.deepEqual(project(files),{files,cache:true,evalConfig:'p/eval-config.json'});
  assert.equal(project({'x.lyk':''}).entryFile,'x.lyk');
  const w=new Wasm(async(method,c)=>({control:{...c,op:'reply',stage:'coarse'}}));
  w.update(key); assert.equal((await w.query('pick',{})).stage,'coarse');
  assert.equal(viewport(1,1,9223372036854775807n).grid.center[0].num,'9223372036854775807');
  assert.deepEqual(viewport().device_box,['0','0','1024','768']);
});
test('mounted roots and 0.2 syntax preserve identity across identical file names',()=>{
  const modules=['a','b'].map(root=>({root,file:'main.lyk'}));
  const g=groups(modules,[{mounts:{pdk:'b'}}]);
  assert.deepEqual(g.get('b').slots,['@pdk']);
  assert.notEqual(...modules.map(logical));
  assert.deepEqual(highlight('laylark_0_2 load package use')[0].filter(([s])=>s.trim()).map(x=>x[1]),['c-kw','c-kw','','']);
});
test('four E.4 warning groups retain lexical locations',()=>{
  const loc={root:'lib',file:'main.lyk',line:5,col:1};
  const warnings=Object.fromEntries(['int_from_num','bbox_redefined','pin_render_cut','label_deleted'].map(k=>[k,{items:[{loc}]}]));
  const rows=diagnostics({diagnostics:[],warnings});
  assert.deepEqual(rows.map(r=>r.code),['int-from-num','bbox-redefined','pin_render_cut','label_deleted']);
  assert(rows.every(r=>r.loc===loc));
});
test('mounted style engine resolves physical layers in both media',()=>{
  for (const medium of ['dark','light']) {
    const r=resolve({scene:{layers:[{ld:[11,0]}]},medium});
    assert(r.layers[0].pickable && r.passes.length);
  }
});
test('default provenance digest matches BLAKE3',()=>{
  assert.equal(digest(new Uint8Array()),'af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262');
});
test('native module graph stays mounted, CSP compatible and free of persistent storage',()=>{
  const base=new URL('../ui/',import.meta.url),seen=new Set();
  function visit(url) {
    if (seen.has(url.href)) return;
    seen.add(url.href);
    assert(url.href.startsWith(base.href));
    const text=readFileSync(url,'utf8');
    const isPrefs=url.href.endsWith('/render/color-scheme.js');
    const isUpdates=url.href===new URL('render/updates.js',base).href;
    const isBadges=url.href===new URL('render/ecosystem-badges.js',base).href;
    assert.doesNotMatch(text,/innerHTML|sessionStorage|document\.cookie|\beval\(/);
    if (!isUpdates && !isBadges) {
      assert.doesNotMatch(text,/https?:\/\//);
    } else if (isUpdates) {
      const allowed=[
        'https://api.github.com/repos/layout-lark/laylark/releases?per_page=30',
        'https://github.com/layout-lark/laylark/releases'
      ];
      const urls=[...text.matchAll(/https?:\/\/[^\s'"`)]+/g)].map((m)=>m[0]);
      assert.deepEqual(urls.sort(),allowed);
      let stripped=text;
      for (const u of allowed) stripped=stripped.split(u).join('');
      assert.doesNotMatch(stripped,/https?:\/\//);
    } else {
      const allowed=[
        'http://www.w3.org/2000/svg',
        'https://plain-analog.github.io/',
        'https://plain-analog.github.io/zh/'
      ];
      const urls=[...new Set([...text.matchAll(/https?:\/\/[^\s'"`)]+/g)].map((m)=>m[0]))];
      assert.deepEqual(urls.sort(),allowed);
      let stripped=text;
      for (const u of allowed) stripped=stripped.split(u).join('');
      assert.doesNotMatch(stripped,/https?:\/\//);
    }
    if (!isPrefs) assert.doesNotMatch(text,/localStorage/);
    else assert.match(text,/if\s*\(\s*embedded\b/);
    for (const [,p] of text.matchAll(/(?:from |import\()['"]([.][^'"]+)['"]/g))
      if (p!=='./') visit(new URL(p,url));
  }
  const html=readFileSync(new URL('index.html',base),'utf8');
  assert.doesNotMatch(html,/\son\w+=|<style(?!\s+id="startup-style">)|<script(?![^>]*src=)/);
  assert.equal((html.match(/<style\b/g)??[]).length,1);
  for (const [,p] of html.matchAll(/(?:href|src)="\/assets\/([^"]+)"/g))
    if (!p.endsWith('.svg')) visit(new URL(p,base));
  assert(seen.size>20);
  for (const f of ['wasm','runtime-worker']) {
    const text=readFileSync(new URL('shells/'+f+'.js',base),'utf8');
    assert.doesNotMatch(text,/https?:|\/control|\/exchange|innerHTML|localStorage/);
  }
});

test('publication rejects illegal steps, masks and unverified retained pages',()=>{
  const extra=tx({...key,target:'tiles',plane_mask:127},block(1,0));
  assert.throws(()=>publish(extra,key,()=>true,63));
  for (const change of [{step:2},{step:4294967296},{target:'tiles',plane_mask:-1},
    {target:'tiles',plane_mask:1023},{target:'tiles',plane_mask:63.5},
    {target:'tiles',plane_mask:63,step:4294967296},
    {retained_pages:[{node:1,page:0,segment_hash:'0'.repeat(64)}]}]) {
    const messages=tx({...key,...change},change.target?block(0,0):block());
    assert.throws(()=>publish(messages,key,()=>true));
  }
});

test('initial HTML fits the two native sockets and keeps favicon mark out of header',()=>{
  const html=readFileSync(new URL('../ui/index.html',import.meta.url),'utf8');
  const assets=Array.from(html.matchAll(/\b(?:href|src|srcset)\s*=\s*["']([^"']+)["']/gi),m=>m[1]);
  assert.deepEqual(assets,['/assets/workbench.css','/assets/boot.js']);
  const headerHtml=html.match(/<header>[\s\S]*?<\/header>/)?.[0]??'';
  assert.doesNotMatch(headerHtml,/<svg\b/);
  assert.match(html,/<svg\s+id="mark"\s+hidden[^>]*>\s*<path\b[^>]*\bd="[^"]+"/);
});

import {spans,coverageChunks,packChunk,widen} from '../ui/render/tiles.js';
import {CoveragePool} from '../ui/render/webgl.js';

test('LLDB does not pin channel packets and spans preserve full/raw/varint order',()=>{
  const packet=new Uint8Array(4*1024*1024), bytes=block(8,2,[2,5]);
  packet.set(bytes,16);
  const tile=decode(packet.subarray(16,16+bytes.length));
  assert.equal(tile.data.buffer.byteLength,2);
  assert.equal(tile.runs,undefined);
  const list=b=>{const out=[];spans(b,(a,z)=>out.push([a,z]));return out;};
  assert.deepEqual(list(tile),[[2,7]]);
  assert.deepEqual(list(decode(block(1,1,[194,1]))),[[1,2],[6,9]]);
  assert.deepEqual(list(decode(block(1,0))),[[0,9]]);
  const malformed=block(8,2,[128,0,1]);
  malformed[48]=25;
  assert.throws(()=>decode(malformed));
});

test('sparse R16UI packing preserves all nine bits and separates far corners',()=>{
  const tiles=Array.from({length:9},(_,kind)=>decode(block(kind,2,[2,5])));
  const far={...tiles[0],x:50000,y:20000};
  const chunks=coverageChunks([...tiles,far]);
  assert.equal(chunks.length,2);
  assert.deepEqual(chunks.map(c=>c.bytes),[10,10]);
  assert.deepEqual([...packChunk(chunks[0])],Array(5).fill(511));
  assert.deepEqual([...packChunk(chunks[1])],Array(5).fill(1));
  for (const k of [1,2]) for (const width of [1,2,3]) assert.equal(widen(width,k,1),(width-1)*k);
  const split=coverageChunks([{...decode(block(0,0)),x:510}]);
  assert.deepEqual(split.map(c=>[c.x,c.w]),[[510,9]]);
});

test('GPU pool evicts hidden chunks first, promotes staged ownership and deletes on cancel/clear',()=>{
  const deleted=[];
  let seq=0;
  const gl={createTexture:()=>++seq,deleteTexture:t=>deleted.push(t),activeTexture(){},bindTexture(){},
    texParameteri(){},pixelStorei(){},texImage2D(){}};
  const pool=new CoveragePool(gl,36);
  const set=()=>({begin:{target:'tiles'},blocks:[decode(block(0,0))]});
  const a=set(),b=set(),c=set();
  pool.stage({begin:{target:'tiles'},blocks:[]},1);
  assert.equal(pool.bytes,0);
  pool.stage(a,1);pool.stage(b,1);
  pool.commit([a.blocks,b.blocks]);
  pool.cancel(1);
  assert.equal(pool.bytes,36);
  pool.chunks(a.blocks)[0].visible=true;
  pool.stage(c,2);
  assert.deepEqual(deleted,[2]);
  assert.equal(pool.bytes,36);
  pool.cancel(2);
  assert.equal(pool.bytes,18);
  pool.clear();
  assert.equal(pool.bytes,0);
  assert.deepEqual(deleted,[2,3,1]);
});
