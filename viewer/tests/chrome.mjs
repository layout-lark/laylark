import {rgbaDesktop,rgbaWeb} from './rgba-browser.mjs';
// Run from the repository root with playwright-core available to Node.
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {readFileSync,mkdtempSync,writeFileSync,rmSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {spawn,execFileSync} from 'node:child_process';
import {createInterface} from 'node:readline';
import {createServer} from 'node:http';
import {once} from 'node:events';
import assert from 'node:assert/strict';

import {nativeOTA,interactions,reviewFixes,nativeRepairSave,polishV2,polishV2ReviewFixes,polishV3,gallery,hierarchyPaths,editorSetText,editorGetText,editorSelection,editorIsReadOnly,editorSetCursor,chooseSubmenu} from './workbench.mjs';
import {coverageParity,atomicDesktop,parallelPreview,desktopSurround,residency,fourLayers,denseFourLayers,retryPreview} from './coverage-browser.mjs';
import {agentAndMinimal} from './agent-browser.mjs';
import {hardening} from './hardening.mjs';

const {chromium}=createRequire(import.meta.url)('playwright-core');
const fixture='viewer/tests/fixtures/contracts.lyk',source=readFileSync(fixture,'utf8');
const browser=await chromium.launch({channel:'chrome',args:['--enable-unsafe-swiftshader']});
const errors=[];
const extraRoutes=new Map();
const server=createServer((req,res)=>{
  const path=new URL(req.url,'http://localhost').pathname;
  if (extraRoutes.has(path)) {
    const entry=extraRoutes.get(path);
    res.setHeader('Content-Type',entry.type);
    res.setHeader('Access-Control-Allow-Origin','*');
    return res.end(entry.body);
  }
  const built=process.env.VIEWER_SITE && path.startsWith('/built/');
  const file=built?join(process.env.VIEWER_SITE,path.slice(7)):path==='/'?'viewer/ui/index.html':path==='/assets/laylark_wasm.wasm'?process.env.LAYLARK_WASM:
    path.startsWith('/assets/')?'viewer/ui/'+path.slice(8):path.startsWith('/packages/')?path.slice(1):null;
  const type={svg:'image/svg+xml',png:'image/png',woff2:'font/woff2',json:'application/json',js:'text/javascript',css:'text/css',wasm:'application/wasm'}[path.split('.').pop()]??'text/html';
  res.setHeader('Content-Type',type+'; charset=utf-8');
  if(!built)res.setHeader('Content-Security-Policy',"default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; worker-src 'self'; connect-src 'self'; img-src 'self' data: blob:; frame-src 'self'");
  if (path==='/host') return res.end('<!doctype html><title>Host</title>');
  if (path==='/favicon.ico') return res.writeHead(204).end();
  if (!file || !/^[\w./:-]+$/.test(path)) return res.writeHead(404).end();
  try { res.end(readFileSync(file)); } catch { res.writeHead(404).end(); }
});
server.listen(0,'127.0.0.1');
await once(server,'listening');
const site='http://127.0.0.1:'+server.address().port;
async function pageAt(url,locale='en-US',deviceScaleFactor=1) {
  const page=await browser.newPage({locale,deviceScaleFactor,viewport:{width:1440,height:900}});
  page.setDefaultTimeout(15000);
  const origin=new URL(url).origin;
  page.on('pageerror',e=>errors.push(e.message));
  page.on('console',m=>{if (m.type()==='error') errors.push(m.text());});
  page.on('requestfailed',r=>errors.push(r.failure().errorText+' '+r.url()));
  page.on('response',r=>{if (r.status()>=400) errors.push(r.url()+' '+r.status());});
  await page.context().route('**/*',r=>{
    if (new URL(r.request().url()).origin===origin) return r.continue();
    errors.push('egress '+r.request().url());return r.abort();
  });
  await page.goto(url);
  return page;
}
async function ready(page,bitmap=false) {
  try {
    await page.waitForFunction(bmp=>
      (bmp ? (state.textContent.includes('Coverage') || state.textContent.includes('RGBA')) : state.textContent.includes('Vectors')) &&
      !document.querySelector('#check').disabled,
      bitmap,{timeout:30000});
  } catch (e) {
    console.log(await page.evaluate(()=>[document.body.innerText.slice(-700)]),errors);throw e;
  }
}
async function contracts(page,bitmap) {
  assert.match(await page.innerText('#backend'),/WebGL2/);
  // §17.6.1 prose banner removed cleanly; truthful state labels remain.
  assert.equal(await page.locator('#intent,#pin').count(),0);
  const run=async (level,root='root:0')=>{
    await page.click('#tab6');await page.selectOption('#tops',root);
    if (['auto','full','0','1'].includes(level)) await page.selectOption('#levelPreset',level);
    else { await page.selectOption('#levelPreset','custom'); await page.fill('#level',level); }
    await page.click('#check');
    await page.waitForFunction(prefix=>findings.innerText.startsWith(prefix),root+' · '+level+' ·');
    return page.innerText('#findings');
  };
  assert.match(await run('0'),/partially checked[\s\S]*skipped 1/);
  assert.match(await run('1','root:1'),/satisfied 1/);
  assert.match(await run('auto'),/skipped/);
  assert.match(await run('full'),/satisfied 2.*violation 1.*waived 1/);
  const pixels=()=>page.waitForFunction(()=>{
    const p=overlay.getContext('2d').getImageData(0,0,overlay.width,overlay.height).data;
    let cyan=0,red=0;
    for(let i=0;i<p.length;i+=4) {
      if (p[i]===52 && p[i+1]===227 && p[i+2]===255) cyan++;
      if (p[i]===255 && p[i+1]===66 && p[i+2]===107) red++;
    }
    return cyan>4 && red>4;
  });
  await pixels();
  const before=await page.innerText('#state');
  await page.hover('#overlay');await page.mouse.wheel(0,75);
  await page.waitForFunction(old=>state.innerText!==old,before);
  await pixels();
  await page.locator('.violation').first().click();
  assert.match(await page.innerText('#position'),/Ln 18/);
  assert.match(await editorSelection(page),/^assert_width/);
  await page.waitForTimeout(400);
  await ready(page,bitmap);
}
async function native(bitmap,toa=false,quick=false) {
  const child=spawn(process.env.LAYLARK_CLI,['serve','--ui-dir','viewer/ui',
    ...toa?['--config',process.env.TOA]:[fixture]],{stdio:['ignore','pipe','inherit']});
  let page;
  try {
    const url=new URL((await createInterface({input:child.stdout})[Symbol.asyncIterator]().next()).value);

    page=await pageAt(url.href);
    await ready(page);
    if (bitmap) { await page.click('#precisionToggle');await page.click('[data-engine="direct"]');await ready(page,true); }
    if (toa) {
      const response=page.waitForResponse(r=>r.url().endsWith('/check'));
      await page.click('#tab6');await page.click('#check');
      const r=await response;
      assert.equal(r.status(),200);
      console.log('TOA',await page.innerText('#state'),(await r.json()).tops.length,'tops');
      await page.waitForFunction(()=>findings.textContent.includes('skipped'));
    } else if (!quick) await contracts(page,bitmap);
  } finally { await page?.close();child.kill(); }
}
async function worker(bitmap) {
  const page=await pageAt(site+'/?bitmap='+Number(bitmap));
  try {
    await page.waitForSelector('#desktopWelcome:not([hidden])');
    assert.equal(await page.locator('#startup').count(),0);
    assert.equal(await page.locator('#sample').count(),0);
    await page.setInputFiles('#files',{name:'contracts.lyk',mimeType:'text/plain',buffer:Buffer.from(source)});
    await page.waitForFunction(()=>tops.options.length===3);
    await ready(page,bitmap);
    await contracts(page,bitmap);
    await regressions(page,bitmap);
  } finally { await page.close(); }
}

async function splashWebGdsAndOpenMenu() {
  // Build a real multi-top GDSII fixture using laylark CLI so Web standalone GDS exercises real GDS bytes.
  const dir=mkdtempSync(join(tmpdir(),'viewer-web-gds-'));
  const lykPath=join(dir,'multi.lyk');
  const gdsPath=join(dir,'multi.gds');
  const multiLyk=`from __future__ import laylark_0_2
M1 = layer(1, 0)
M2 = layer(2, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="leaf", tech=T)
def leaf():
    place(box((0, 0), (4, 2)), layer=M1)
@cell(name="top_a", tech=T)
def top_a():
    place(leaf(), x=0, y=0)
    place(box((6, 0), (8, 2)), layer=M2)
@cell(name="top_b", tech=T)
def top_b():
    place(leaf(), x=10, y=0)
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(top_a())
    place(top_b())
`;
  writeFileSync(lykPath,multiLyk);
  execFileSync(process.env.LAYLARK_CLI,['build',lykPath,'-o',gdsPath],{stdio:'inherit'});
  const gdsBytes=readFileSync(gdsPath);
  extraRoutes.set('/test-fixtures/demo.lyk',{type:'text/plain; charset=utf-8',body:Buffer.from(multiLyk)});
  extraRoutes.set('/test-fixtures/multi.gds',{type:'application/octet-stream',body:gdsBytes});
  try {
    // 1. Bare Web launch: splash removed, empty Welcome state, NO built-in Contacts/Bus, File > Open submenu.
    const page=await pageAt(site);
    try {
      await page.waitForSelector('#desktopWelcome:not([hidden])');
      assert.equal(await page.locator('#startup').count(),0);
      assert.equal(await page.evaluate(()=>document.body.classList.contains('starting')),false);
      assert.equal(await page.locator('#sample').count(),0);
      assert.equal(await page.evaluate(()=>window.laylarkViewer.state().design.loaded),false);
      for (const id of ['#welcomeOpenFile','#welcomeOpenFolder','#welcomeOpenManifest','#welcomeOpenUrl','#welcomeOpenClipboard']) {
        assert.equal(await page.isVisible(id),true,`welcome button ${id} must be visible`);
      }
      // Pressing F5 / Ctrl+R on the empty Web welcome screen is a clean no-op (zero errors).
      await page.keyboard.press('F5');
      await page.keyboard.press('Control+r');
      await page.waitForTimeout(80);
      assert.equal(await page.isVisible('#desktopWelcome'),true);
      await page.click('#fileMenu');
      assert.equal(await page.locator('#menu .menu-item',{hasText:'Built-in Examples'}).count(),0);
      await page.locator('#menu .menu-item',{hasText:'Open'}).first().hover();
      await page.waitForSelector('.submenu');
      const openIds=await page.locator('.submenu [data-menu-id]').evaluateAll(els=>els.map(e=>e.dataset.menuId));
      assert.deepEqual(openIds,['open-file','open-folder','open-manifest','open-url','open-clipboard']);
      await page.keyboard.press('Escape');

      // 2. Standalone .gds open in Web: readonly_gds, multi-top switching, Library dock, vectors + bitmap + pick.
      await page.setInputFiles('#files',{name:'multi.gds',mimeType:'application/octet-stream',buffer:gdsBytes});
      await page.waitForFunction(()=>state.textContent.includes('Vectors') && crumb.textContent.includes('top_a') && crumb.textContent.includes('top_b'));
      assert.equal(await page.isHidden('#desktopWelcome'),true);
      assert.equal(await page.isVisible('#left #p1'),true,'readonly GDS switches to Library tab');
      assert.equal(await page.isDisabled('#editText'),true);
      assert.equal(await page.isDisabled('#save'),true);
      assert.equal(await page.isDisabled('#check'),true);
      assert.equal(await page.evaluate(()=>window.laylarkViewer.state().design.readonly),true);
      // Verify single-canvas Web RGBA works on standalone Web GDS too, then pick a shape.
      await chooseSubmenu(page,'#viewMenu','Render Mode','render-2');
      await page.waitForFunction(()=>state.textContent.includes('RGBA') || state.textContent.includes('Coverage'));
      await chooseSubmenu(page,'#viewMenu','Render Mode','render-0');
      await page.waitForFunction(()=>state.textContent.includes('Vectors'));
      const pickRes=await page.evaluate(async()=>{
        const r=await window.laylarkViewer.run('pick',{x:1500,y:1000});
        return r;
      });
      assert.equal(pickRes.ok,true);
      assert.ok(pickRes.result,'expected pick hit on Web standalone GDS');

      // 3. Open URL dialog: validates invalid URL inline, then opens same-origin .lyk URL.
      await chooseSubmenu(page,'#fileMenu','Open','open-url');
      await page.waitForSelector('#openUrlModal[open]');
      await page.fill('#openUrlInput','http://example.com/disallowed.lyk');
      await page.click('#openUrlSubmit');
      await page.waitForSelector('#openUrlError:not([hidden])');
      assert.equal(await page.evaluate(()=>openUrlModal.open),true);
      await page.fill('#openUrlInput',site+'/test-fixtures/demo.lyk');
      await page.click('#openUrlSubmit');
      await page.waitForFunction(()=>state.textContent.includes('Vectors') && !document.querySelector('#check').disabled && editor.cm.state.doc.toString().includes('top_a'));

      // 4. Open Manifest with local eval-config.json shows clear guidance modal.
      await page.setInputFiles('#manifestFile',{name:'eval-config.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify({
        schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',entry_file:'main.lyk',roots:{app:{path:'.'}}
      }))});
      await page.waitForSelector('#modal[open]');
      assert.match(await page.innerText('#message'),/toa lay export --mode web/i);
      await page.click('#modal form button');

      // 5. Load from Clipboard (Ctrl+Shift+V): 220-line preview (first 200 shown) + manual paste fallback with envelope JSON.
      const longLyk=multiLyk+'\n'+Array.from({length:210},(_,i)=>`# pad line ${i+1}`).join('\n');
      await page.evaluate(txt=>{
        Object.defineProperty(navigator,'clipboard',{configurable:true,value:{readText:async()=>txt}});
      },longLyk);
      await page.keyboard.press('Control+Shift+V');
      await page.waitForSelector('#clipboardModal[open]');
      assert.match(await page.innerText('#clipboardStats'),/first 200 lines shown/i);
      assert.equal(await page.locator('#clipboardModal input[name="clipboard-kind"][value="lyk"]').isChecked(),true);
      await page.click('#clipboardLoad');
      await page.waitForFunction(()=>document.getElementById('project').textContent.includes('clipboard.lyk') && state.textContent.includes('Vectors'));

      // Manual paste fallback when clipboard permission fails -> paste inline workspace envelope JSON.
      const evalCfg=JSON.stringify({schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',entry_file:'main.lyk',roots:{app:{path:'d0001'}}});
      const envJson=JSON.stringify({
        schema:'laylark.workspace_envelope',schema_version:'0.1',eval_config:evalCfg,
        directories:{d0001:{files:{'main.lyk':{sha256:createHash('sha256').update(multiLyk).digest('hex'),size:Buffer.byteLength(multiLyk),text:multiLyk}}}}
      });
      await page.evaluate(()=>{
        Object.defineProperty(navigator,'clipboard',{configurable:true,value:{readText:async()=>{throw Error('Denied');}}});
      });
      await chooseSubmenu(page,'#fileMenu','Open','open-clipboard');
      await page.waitForSelector('#clipboardModal[open]');
      await page.waitForSelector('#clipboardPasteInput');
      await page.fill('#clipboardPasteInput',envJson);
      assert.equal(await page.locator('#clipboardModal input[name="clipboard-kind"][value="json"]').isChecked(),true);
      await page.click('#clipboardLoad');
      await page.waitForFunction(()=>state.textContent.includes('Vectors') && window.laylarkViewer.state().design.readonly===true);
    } finally { await page.close(); }

    // 6. ?url= same-origin .gds loads directly under splash and clears splash cleanly.
    const urlGdsPage=await pageAt(site+'/?url='+encodeURIComponent(site+'/test-fixtures/multi.gds'));
    try {
      await urlGdsPage.waitForFunction(()=>!document.getElementById('startup') && state.textContent.includes('Vectors') && crumb.textContent.includes('top_a'));
    } finally { await urlGdsPage.close(); }

    // 7. ?url= cross-origin clears splash BEFORE showing #envelopeApproveModal, makes zero network egress when cancelled,
    //    and falls back cleanly to the Welcome screen (not stuck on Opening…).
    const urlCrossPage=await pageAt(site+'/?url='+encodeURIComponent('https://example.org/design.lyk'));
    try {
      await urlCrossPage.waitForSelector('#envelopeApproveModal[open]');
      assert.equal(await urlCrossPage.locator('#startup').count(),0,'splash must clear before cross-origin approval modal');
      await urlCrossPage.click('#envelopeApproveCancel');
      await urlCrossPage.waitForFunction(()=>!document.getElementById('envelopeApproveModal').open);
      await urlCrossPage.waitForSelector('#desktopWelcome:not([hidden])');
      assert.match(await urlCrossPage.innerText('#state'),/cancelled/i);
    } finally { await urlCrossPage.close(); }
    console.log('Splash, empty welcome, Web standalone GDS, Open submenu, Open URL, ?url=, and Clipboard E2E verified');
  } finally {
    extraRoutes.delete('/test-fixtures/demo.lyk');
    extraRoutes.delete('/test-fixtures/multi.gds');
    rmSync(dir,{recursive:true,force:true,maxRetries:3});
  }
}

async function regressions(page,bitmap) {
  const diagonal=`from __future__ import laylark_0_2
A = layer(1, 0)
class T(BaseTech):
    dbu = nm
    grid = nm
@cell(name="unit", tech=T)
def unit():
    place(box((0,0),(1,1)), layer=A)
    place(box((2,2),(3,3)), layer=A)
    assert_space(sel.own(A), 2, name="near")
@entry(tech=T, dbu=nm, grid=nm)
def main():
    place(unit())
`;
  const dot=readFileSync('conformance/checker/e22-mixed-roots.lyk','utf8')
    .replace('label_pos=(n, 1)','label_pos=(2, 3)').replace('"AA"','"ZZ"').replace('    place(GOOD())','');
  const box=diagonal.replace('    place(box((2,2),(3,3)), layer=A)\n','')
    .replace('assert_space','assert_width')
    .replace('@entry','    assert_width(sel.own(A), 2, name="permit")\n    waiver("review", target="permit")\n@entry');
  async function load(text) {
    const previous=await page.innerText('#state');
    await page.setInputFiles('#files',{name:'main.lyk',mimeType:'text/plain',buffer:Buffer.from(text)});
    await page.waitForFunction(old=>state.innerText!==old,previous);
    await ready(page,bitmap);
    await page.click('#tab6');await page.click('#check');
    await page.waitForSelector('.violation');
  }
  for (const [src,kind] of [[diagonal,'segment'],[dot,'point']]) {
    await load(src);
    await page.locator('.violation').last().click();
    await page.waitForFunction(()=>{
      const p=overlay.getContext('2d').getImageData(Math.floor(overlay.width/2)-4,Math.floor(overlay.height/2)-4,9,9).data;
      return p.some((v,i)=>i%4===0 && v===255 && p[i+1]===66 && p[i+2]===107);
    });
    console.log(kind,'center pixel',bitmap);
  }
  await load(box);
  const colors=()=>page.waitForFunction(()=>{
    const p=overlay.getContext('2d').getImageData(0,0,overlay.width,overlay.height).data;
    let red=0,cyan=0,orange=0;
    for (let i=0;i<p.length;i+=4) {
      if (p[i]===255 && p[i+1]===66 && p[i+2]===107) red++;
      if (p[i]===52 && p[i+1]===227 && p[i+2]===255) cyan++;
      if (p[i]===255 && p[i+1]===178 && p[i+2]===77) orange++;
    }
    return red>5 && cyan>5 && orange>5;
  });
  await page.click('#overlay');
  await colors();
  await page.keyboard.press('Escape');
  await editorSetCursor(page,'place(box');
  await page.click('#find');
  await page.waitForFunction(()=>!findStatus.hidden && /Highlighted/.test(findStatus.textContent));
  await colors();
  console.log('coincident selection and search',bitmap);
}

async function nativePreview() {
  const dir=mkdtempSync(join(tmpdir(),'viewer-preview-'));
  const file=join(dir,'main.lyk');
  writeFileSync(file,denseFourLayers);
  const child=spawn(process.env.LAYLARK_CLI,['serve','--ui-dir','viewer/ui',file],{stdio:['ignore','pipe','inherit']});
  let page;
  try {
    page=await pageAt((await createInterface({input:child.stdout})[Symbol.asyncIterator]().next()).value);
    await ready(page);
    await retryPreview(page);
  } finally {
    await page?.close();
    child.kill();
    rmSync(dir,{recursive:true,force:true,maxRetries:3});
  }
}

async function conflict(){
  const startErrors=errors.length;
  const text=source.replaceAll('\r\n','\n');
  const dir=mkdtempSync(join(tmpdir(),'viewer-conflict-'));
  const file=join(dir,'main.lyk');writeFileSync(file,text);
  const child=spawn(process.env.LAYLARK_CLI,['serve','--ui-dir','viewer/ui',file],{stdio:['ignore','pipe','inherit']});
  let page;
  try{
    page=await pageAt((await createInterface({input:child.stdout})[Symbol.asyncIterator]().next()).value);
    await ready(page);
    await page.click('#editText');
    const draft=text+'\n# unsaved',external=text+'\n# other';
    await editorSetText(page,draft);writeFileSync(file,external);
    await page.waitForFunction(()=>banner.textContent.includes('disk changed'));
    await page.click('#save');await page.click('#conflict [value=cancel]');
    assert.equal(await editorGetText(page),draft);
    assert.equal(readFileSync(file,'utf8'),external);
    await page.click('#save');await page.click('#conflict [value=reload]');
    await page.waitForFunction(text=>editor.cm.state.doc.toString()===text&&banner.hidden&&state.textContent.startsWith('r2')&&!document.querySelector('#check').disabled,external);
    if(await editorIsReadOnly(page))await page.click('#editText');
    await editorSetText(page,draft);writeFileSync(file,text+'\n# newer');
    await page.waitForFunction(()=>banner.textContent.includes('disk changed'));
    await page.click('#save');await page.click('#overwrite');
    await page.waitForFunction(()=>state.textContent.includes('Saved')||state.textContent.includes('r4'));
    assert.equal(readFileSync(file,'utf8'),draft);
    const expected=errors.splice(startErrors);
    assert.equal(expected.filter(msg=>msg.endsWith('/save 409')).length,3);
    for(const msg of expected)assert.match(msg,/\/save 409$|^Failed to load resource: .*status of 409 /);
    console.log('Native 409 cancel, reload, revalidated overwrite');
  }finally{await page?.close();child.kill();rmSync(dir,{recursive:true,force:true,maxRetries:3})}
}

async function abortReport(key) {
  const dir=mkdtempSync(join(tmpdir(),'viewer-abort-'));
  const config=join(dir,'eval-config.json');
  writeFileSync(join(dir,'main.lyk'),source);
  writeFileSync(config,JSON.stringify({schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',
    entry_file:'main.lyk',roots:{app:{path:'.'}},resource_limits:{[key]:1}}));
  const child=spawn(process.env.LAYLARK_CLI,['serve','--ui-dir','viewer/ui','--config',config],
    {stdio:['ignore','pipe','inherit']});
  let page;
  try {
    page=await pageAt((await createInterface({input:child.stdout})[Symbol.asyncIterator]().next()).value);
    await ready(page);
    await page.click('#tab6');await page.selectOption('#levelPreset','full');
    await page.click('#check');
    await page.waitForFunction(()=>findings.textContent.includes('resource_abort'));
    const text=await page.innerText('#findings');
    assert.match(text,/Incomplete.*[\s\S]*unexecuted statements unknown/);
    assert.doesNotMatch(text,/undefined/);
    console.log('native resource_abort',key);
  } finally {
    await page?.close();
    child.kill();
    rmSync(dir,{recursive:true,force:true,maxRetries:3});
  }
}

async function embed() {
  const page=await pageAt(site+'/host');
  try {
    await page.addInitScript(()=>{
      window.access=[];
      for (const [obj,key] of [[window,'localStorage'],[window,'sessionStorage'],[window,'indexedDB'],[document,'cookie']]) {
        const trap=()=>{window.access.push(key);throw Error(key);};
        Object.defineProperty(obj,key,{get:trap,set:trap});
      }
    });
    await page.evaluate(async()=>{
      window.events=[];
      window.addEventListener('message',e=>{
        if (typeof e.data==='string') events.push(JSON.parse(e.data));
      });
      for (const origin of ['', '&origin=*','&origin=null','&origin=bad','&origin=https://invalid.example']) {
        const frame=document.createElement('iframe');
        frame.src='/?embed=1'+origin;
        await new Promise(resolve=>{frame.onload=resolve;document.body.append(frame);});
        const state=frame.contentDocument.getElementById('state');
        for (let i=0;i<200 && state.textContent==='Opening…';i++)
          await new Promise(resolve=>setTimeout(resolve,20));
        if (!/origin|URL/.test(state.textContent)) throw Error(state.textContent);
        if (frame.contentWindow.access.length) throw Error('Storage access');
        frame.remove();
      }
    });
    assert.deepEqual(await page.evaluate(()=>events),[]);
    await page.evaluate(async()=>{
      const {mount}=await import('/packages/viewer/index.js');
      window.received=[];
      window.controller=mount(document.body,location.origin+'/?shell=serve#'+'a'.repeat(64),e=>received.push(e));
      controller.frame.width=1250;controller.frame.height=750;
    });
    const wait=type=>page.waitForFunction(t=>received.some(e=>e.type===t),type);
    const send=(type,data)=>page.evaluate(cmd=>controller.send(cmd),{type,data});
    await wait('ready');
    const frame=page.frames().find(f=>f!==page.mainFrame());
    assert.equal(await frame.locator('#startup').count(),0,'embed must clear #startup immediately');
    assert.equal(await frame.evaluate(()=>document.body.classList.contains('starting')),false);
    const token=await page.evaluate(()=>events[0].token);
    await page.evaluate(token=>{
      const host=controller.frame.contentWindow;
      const msg={type:'bogus',token};
      host.postMessage(JSON.stringify({...msg,token:'bad'}),location.origin);
      host.postMessage(JSON.stringify({...msg,data:'界'.repeat(1500000)}),location.origin);
      host.dispatchEvent(new MessageEvent('message',{data:JSON.stringify(msg),source:window,origin:'https://invalid.example'}));
    },token);
    await frame.evaluate(token=>window.postMessage(JSON.stringify({type:'bogus',token}),location.origin),token);
    await send('load',{source});
    await wait('status');
    assert.deepEqual(await page.evaluate(()=>received.filter(e=>e.type==='error')),[]);
    await send('view',{cx:500,cy:500,s:0.12});
    await page.waitForFunction(()=>received.some(e=>e.data?.view?.s===0.12));
    await send('fit');
    await send('layer',{layer:[1,0],visible:false});
    await frame.waitForFunction(()=>!document.querySelector('#layers input').checked);
    await send('layer',{layer:[1,0],visible:true});
    await send('highlight',{box:[0,0,1000,1000]});
    let selections=0;
    async function select(box) {
      await send('select',{box});
      await page.waitForFunction(n=>received.filter(e=>e.type==='selection').length===n,++selections);
      return page.evaluate(()=>received.filter(e=>e.type==='selection').at(-1).data);
    }
    for (const s of [0.125,0.15]) {
      await send('view',{cx:500,cy:500,s});
      await page.waitForFunction(scale=>received.some(e=>e.data?.view?.s===scale),s);
      assert.equal(await select([1001,400,1002,600]),null);
    }
    const inside=[450,450,550,550];
    assert.ok(await select(inside));
    await send('layer',{layer:[1,0],visible:false});
    await page.waitForFunction(n=>received.filter(e=>e.type==='selection').length===n,++selections);
    assert.equal(await page.evaluate(()=>received.filter(e=>e.type==='selection').at(-1).data),null);
    assert.equal(await select(inside),null);
    await send('layer',{layer:[1,0],visible:true});
    assert.ok(await select(inside));
    console.log('exact misses at 0.125 and 0.15, visible/hidden/visible selection');
    await send('check',{level:'full',root:'root:0'});
    await wait('check');
    assert.equal(await page.evaluate(()=>received.find(e=>e.type==='check').data.tops[0].summary.state_counts.waived),1);
    // Verify unified compact embed UI at 600x400: #minimal-path, always-visible 29x29 #tools,
    // #marks & #p6 hidden, 3-option Web #precisionMenu, popover mutual exclusion, zero overlap/overflow, zero storage access.
    await page.evaluate(()=>{controller.frame.width=600;controller.frame.height=400;});
    const embedCompact=await frame.evaluate(()=>{
      const overlap=(a,b)=>a.left<b.right&&a.right>b.left&&a.top<b.bottom&&a.bottom>b.top;
      const inBounds=r=>r.left>=0&&r.top>=0&&r.right<=innerWidth+1&&r.bottom<=innerHeight+1;
      const tools=document.getElementById('tools');
      const path=document.getElementById('minimal-path');
      const btns=[...tools.querySelectorAll(':scope > button, #depthToggle, #precisionToggle')].filter(b=>getComputedStyle(b).display!=='none'&&(!b.closest('#precisionRail')||getComputedStyle(b.closest('#precisionRail')).display!=='none'));
      return {
        noOldToolbar:!document.getElementById('minimal-toolbar'),
        noDepthSelect:!document.getElementById('depthSelect'),
        toolsOpacity:getComputedStyle(tools).opacity,
        pathText:path.textContent.trim(),
        toolsInBounds:inBounds(tools.getBoundingClientRect()),
        pathInBounds:inBounds(path.getBoundingClientRect()),
        overlapPathTools:overlap(path.getBoundingClientRect(),tools.getBoundingClientRect()),
        hasDepthBtn:btns.some(b=>b.id==='depthToggle'),
        hasQuickLayers:btns.some(b=>b.id==='minimal-layers'),
        hasMarksBtn:btns.some(b=>b.id==='marks'),
        marksHidden:getComputedStyle(document.getElementById('marks')).display==='none',
        p6Hidden:getComputedStyle(document.getElementById('p6')).display==='none',
        minimalFullHidden:document.getElementById('minimal-full').hidden,
        layerPickHidden:getComputedStyle(document.getElementById('layerPickToggle')).display==='none',
        btnSizes:btns.map(b=>[b.id,Math.round(b.getBoundingClientRect().width),Math.round(b.getBoundingClientRect().height)])
      };
    });
    assert.equal(embedCompact.noOldToolbar,true);
    assert.equal(embedCompact.noDepthSelect,true);
    assert.equal(embedCompact.toolsOpacity,'1');
    assert.ok(embedCompact.pathText.length>0);
    assert.equal(embedCompact.toolsInBounds,true);
    assert.equal(embedCompact.pathInBounds,true);
    assert.equal(embedCompact.overlapPathTools,false);
    assert.equal(embedCompact.hasDepthBtn,true);
    assert.equal(embedCompact.hasQuickLayers,true);
    assert.equal(embedCompact.hasMarksBtn,false);
    assert.equal(embedCompact.marksHidden,true);
    assert.equal(embedCompact.p6Hidden,true);
    assert.equal(embedCompact.minimalFullHidden,true);
    assert.equal(embedCompact.layerPickHidden,true);
    assert.equal(await frame.isVisible('#marks'),false);
    assert.equal(await frame.isVisible('#p6'),false);
    for (const [id,w,h] of embedCompact.btnSizes) assert.deepEqual([w,h],[29,29],`embed #tools ${id}`);
    await frame.click('#minimal-layers');
    assert.equal(await frame.isVisible('#quick-layers'),true);
    await frame.click('#depthToggle');
    assert.equal(await frame.isVisible('#quick-layers'),false);
    assert.equal(await frame.isVisible('#depthMenu'),true);
    const embedDepthBounds=await frame.evaluate(()=>{
      const overlap=(a,b)=>a.left<b.right&&a.right>b.left&&a.top<b.bottom&&a.bottom>b.top;
      const inBounds=r=>r.left>=0&&r.top>=0&&r.right<=innerWidth+1&&r.bottom<=innerHeight+1;
      const dm=document.getElementById('depthMenu').getBoundingClientRect();
      return {
        inBounds:inBounds(dm),
        overlapTools:overlap(dm,document.getElementById('tools').getBoundingClientRect()),
        overlapPath:overlap(dm,document.getElementById('minimal-path').getBoundingClientRect())
      };
    });
    assert.deepEqual(embedDepthBounds,{inBounds:true,overlapTools:false,overlapPath:false});
    await frame.click('#depthMenu [data-depth="1"]');
    assert.equal(await frame.textContent('#depthToggle'),'L1');
    await frame.click('#depthToggle');
    await frame.click('#depthMenu [data-depth="all"]');
    await frame.click('#precisionToggle');
    assert.equal(await frame.isVisible('#depthMenu'),false);
    assert.equal(await frame.isVisible('#quick-layers'),false);
    assert.equal(await frame.isVisible('#precisionMenu'),true);
    assert.deepEqual(await frame.evaluate(()=>[
      document.querySelector('#precisionMenu .render-options')?.dataset.cols,
      ...[...document.querySelectorAll('#precisionMenu [data-engine]')].map(b=>b.dataset.engine)
    ]),['3','auto','vectors','direct']);
    // VIEW-R4: verify wrapped 2-column #tools at 600x300 keeps #quick-layers & #depthMenu completely uncovered.
    await page.evaluate(()=>{controller.frame.width=600;controller.frame.height=300;});
    await frame.click('#minimal-layers');
    const embedWrapped=await frame.evaluate(()=>{
      const overlap=(a,b)=>a.left<b.right&&a.right>b.left&&a.top<b.bottom&&a.bottom>b.top;
      const inBounds=r=>r.left>=0&&r.top>=0&&r.right<=innerWidth+1&&r.bottom<=innerHeight+1;
      const tools=document.getElementById('tools').getBoundingClientRect();
      const path=document.getElementById('minimal-path').getBoundingClientRect();
      const ql=document.getElementById('quick-layers').getBoundingClientRect();
      return {
        toolsWrapped:tools.width>40,
        qlInBounds:inBounds(ql),
        overlapQlTools:overlap(ql,tools),
        overlapPathTools:overlap(path,tools)
      };
    });
    assert.deepEqual(embedWrapped,{toolsWrapped:true,qlInBounds:true,overlapQlTools:false,overlapPathTools:false});
    await frame.click('#depthToggle');
    const embedWrappedDepth=await frame.evaluate(()=>{
      const overlap=(a,b)=>a.left<b.right&&a.right>b.left&&a.top<b.bottom&&a.bottom>b.top;
      const inBounds=r=>r.left>=0&&r.top>=0&&r.right<=innerWidth+1&&r.bottom<=innerHeight+1;
      const dm=document.getElementById('depthMenu').getBoundingClientRect();
      return {
        inBounds:inBounds(dm),
        overlapTools:overlap(dm,document.getElementById('tools').getBoundingClientRect())
      };
    });
    assert.deepEqual(embedWrappedDepth,{inBounds:true,overlapTools:false});
    await frame.click('#depthToggle');
    await page.evaluate(()=>{controller.frame.width=1250;controller.frame.height=750;});
    assert.equal(await frame.isVisible('#p6'),false);
    assert.deepEqual(await frame.evaluate(()=>access),[]);
    const config={schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',entry_file:'main.lyk',
      roots:{app:{path:'app',mounts:{pdk:'lib'}},lib:{path:'lib'}}};
    await send('load',{files:{'eval-config.json':JSON.stringify(config),
      'app/main.lyk':source.replace('A = layer(1, 0)','load("@pdk/main.lyk", "A")'),
      'lib/main.lyk':'from __future__ import laylark_0_2\nA = layer(1, 0)\n'}});
    await frame.waitForFunction(()=>tree.innerText.includes('lib') && !document.querySelector('#check').disabled);
    await send('check');
    await page.waitForFunction(()=>received.filter(e=>e.type==='check').length===2);
    assert.deepEqual(await page.evaluate(()=>received.filter(e=>e.type==='error')),[]);
    await frame.evaluate(async()=>{
      const {Wasm}=await import('/assets/shells/wasm.js');
      const original=Wasm.prototype.check;
      window.checkCalls=0;
      Wasm.prototype.check=function(...args) { window.checkCalls++;return original.apply(this,args); };
    });
    for (const data of [42,[],{check_level:'full',top:'root:1'},null,{level:1}])
      await send('check',data);
    await page.waitForFunction(()=>received.filter(e=>e.type==='error').length===5);
    // A valid request is a queue barrier for any accidental default checks.
    await send('check',{root:'root:0',level:'full'});
    await page.waitForFunction(()=>received.filter(e=>e.type==='check').length===3);
    assert.equal(await frame.evaluate(()=>checkCalls),1);

    await send('view',{cx:0,cy:0,s:-1});
    await page.waitForFunction(()=>received.filter(e=>e.type==='error').length===6);
    await send('select',{box:[1,0,0,1]});
    await send('highlight',{box:[0,1,1,0]});
    await page.waitForFunction(()=>received.filter(e=>e.type==='error' && e.data.includes('ordered')).length===2);
    assert.equal(await page.evaluate(()=>received.filter(e=>e.type==='selection').length),selections);
    assert.deepEqual(await frame.evaluate(()=>access),[]);
    const previous=await page.evaluate(()=>received.filter(e=>e.type==='status').at(-1).data.generation);
    const beforeFailure=await page.evaluate(()=>received.length);
    await send('load',{source:'invalid !!!'});
    await page.waitForFunction(()=>received.some(e=>e.type==='status' && e.data.stale));
    await frame.waitForSelector('#banner');
    assert.match(await frame.innerText('#issues'),/E\d/);
    const count=await page.evaluate(()=>received.length);
    await send('fit');
    await page.waitForFunction(n=>received.slice(n).some(e=>e.type==='status'),count);
    const events=await page.evaluate(n=>received.slice(n),beforeFailure);
    assert.ok(events.some(e=>e.type==='error' && /E\d/.test(e.data)));
    assert.match(await frame.innerText('#checkRevision'),/Stale.*Recording r/);
    const statuses=events.filter(e=>e.type==='status');
    assert.ok(statuses.length>=2 && statuses.every(e=>e.data.stale && e.data.generation===previous+1));
    await page.evaluate(()=>controller.dispose());
    console.log('iframe checks passed');
  } finally { await page.close(); }
}

try {
  await agentAndMinimal(pageAt,site,ready);
  await coverageParity(pageAt,site,ready);
  await atomicDesktop(pageAt,site);
  await rgbaDesktop(pageAt,site);
  await rgbaWeb(pageAt,site);
  await parallelPreview(pageAt,site);
  await desktopSurround(pageAt,site);
  await residency(pageAt,site,ready);
  await nativePreview();
  await hierarchyPaths({pageAt,ready,fixture,source,site});
  await nativeOTA({pageAt,ready});
  if(process.env.VIEWER_SITE)await gallery(pageAt,site+'/built/zh/gallery.html');
  await interactions({pageAt,site,source,ready});
  await reviewFixes({pageAt,site,source,ready});
  await polishV2({pageAt,ready,site});
  await polishV2ReviewFixes({pageAt,ready,site});
  await polishV3({pageAt,ready,site,source});
  await nativeRepairSave({pageAt,source,ready});
  await conflict();
  await hardening({site,pageAt,ready,source});
  await splashWebGdsAndOpenMenu();
  await embed();
  for (const key of ['max_occurrences','max_vertices']) await abortReport(key);
  for (const bitmap of [false,true]) {
    await native(bitmap);console.log('native',bitmap);
    await worker(bitmap);console.log('worker',bitmap);
  }
  if (process.env.TOA) await native(false,true);
  for (let i=0;i<30;i++) await native(false,false,true);
  console.log('30 cold launches');
  assert.deepEqual(errors,[]);
} finally { console.log(errors);await browser.close();server.close(); }
