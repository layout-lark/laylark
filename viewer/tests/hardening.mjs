import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import {chmodSync,mkdirSync,mkdtempSync,readFileSync,writeFileSync,rmSync} from 'node:fs';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {editorSetText,editorGetText,editorIsReadOnly,editorSetCursor} from './workbench.mjs';
import {sample} from '../ui/shells/wasm.js';

const config={schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',
  entry_file:'main.lyk',roots:{app:{path:'.'}}};

export async function hardening({site,pageAt,ready,source}) {
  const duplicate=source.replace('    place(contracts())','    place(contracts())\n    place(contracts())');
  const page=await pageAt(site);
  try {
    await page.waitForSelector('#desktopWelcome:not([hidden])');
    await page.setInputFiles('#files',{name:'main.lyk',mimeType:'text/plain',buffer:Buffer.from(sample)});
    await ready(page);
    await observe(page);
    await restart(page,source);
    await inspectorAfterFit(page);
    await delayed(page);
    await load(page,duplicate);
    await duplicates(page);
    await pan(page);
    for (const key of ['max_occurrences','max_vertices']) {
      await load(page,source,{...config,resource_limits:{[key]:1}});
      await page.click('#tab6');await page.selectOption('#levelPreset','full');
      await page.click('#check');
      await page.waitForFunction(()=>findings.textContent.includes('resource_abort'));
      console.log('Worker resource_abort',key);
    }
    await load(page,source,{...config,roots:{app:{path:'.'},lib:{path:'.'}}});
    assert.ok(await page.evaluate(()=>editor.cm.state.readOnly && document.querySelector('#save').disabled));
    await hidden(page,source);
  } finally { await page.close(); }
  const canvas=await pageAt(site+'/?renderer=canvas2d');
  try {
    await canvas.waitForSelector('#desktopWelcome:not([hidden])');
    await canvas.setInputFiles('#files',{name:'main.lyk',mimeType:'text/plain',buffer:Buffer.from(sample)});
    await ready(canvas);
    await observe(canvas);
    await hidden(canvas,source,false);
  } finally { await canvas.close(); }
  await nativeFiles(pageAt,ready,source);
  await legacyScene(pageAt,site);
}

async function legacyScene(pageAt,site) {
  const page=await pageAt(site+'/host');
  try {
    const fixture=readFileSync(new URL('./fixtures/small.llsc',import.meta.url));
    const result=await page.evaluate(async bytes=>{
      const {parseScene,sourcesInLines}=await import('/assets/scene.js');
      const {Canvas2DRenderer}=await import('/assets/render/canvas2d.js');
      const {resolve}=await import('/assets/styles/resolve.js');
      const scene=parseScene(Uint8Array.from(bytes).buffer);
      const canvas=document.createElement('canvas'),overlay=document.createElement('canvas');
      document.body.append(canvas,overlay);
      const renderer=new Canvas2DRenderer(canvas,overlay);
      const styles=resolve({scene,files:[],medium:'dark'});
      renderer.setScene(scene);
      renderer.setStyles(styles);
      renderer.highlightSources(sourcesInLines(scene,'top.lyk',18));
      renderer.draw();
      const {cx,cy,s}=renderer.view;
      const [hit]=renderer.pick(canvas.clientWidth/2+(500-cx)*s,canvas.clientHeight/2-(500-cy)*s,'level');
      renderer.select(hit);
      renderer.setStyles(styles);
      renderer.draw();
      return [renderer.lastFrame.refBoxes.length,renderer.sel?.kind,renderer.sel?.ri];
    },[...fixture]);
    assert.deepEqual(result,[1,'inst',0]);
    console.log('legacy small.llsc line 18: one highlighted placement, instance 0 retained after restyling');
  } finally { await page.close(); }
}

async function caret(page) {
  return page.evaluate(()=>{
    const st=editor.cm.state;
    const pos=st.selection.main.from;
    const line=st.doc.lineAt(pos);
    return [line.number,pos-line.from+1];
  });
}

async function firstLine(page) {
  await page.evaluate(()=>{
    const cm=editor.cm;
    cm.dispatch({selection:{anchor:0}});
  });
  assert.deepEqual(await caret(page),[1,1]);
}

async function inspectorAfterFit(page) {
  await clickWorld(page,500,500);
  await page.click('#tab5');await page.waitForSelector('#actions button');
  assert.equal(await page.locator('#hits button').count(),2);
  await firstLine(page);
  const stateBefore=await page.innerText('#state');
  await page.click('#fit');
  await page.waitForFunction(previous=>state.innerText!==previous,stateBefore);
  await page.locator('#actions button').first().click();
  assert.equal((await caret(page))[0],16);
  await page.getByRole('button',{name:'Replay element'}).click();
  await page.waitForSelector('#actions .replay-status');
  const verifiedBytes=Number(await page.locator('#actions .replay-status').getAttribute('data-verified-bytes'));
  assert.ok(verifiedBytes>0);
  assert.equal(await page.locator('#actions .replay-status').getAttribute('data-complete-status'),'ok');
  await page.locator('#hits button').nth(1).click();
  await page.waitForFunction(()=>renderer.sel?.root===1 && actions.textContent.includes('· 10'));
  assert.equal((await caret(page))[0],10);
  assert.equal(await page.evaluate(()=>renderer.scene.structs[renderer.sel.si].name),'child');
  console.log('Fit: source line 16, replay',verifiedBytes,'verified bytes, child line 10');
  await page.keyboard.press('Escape');
}

// Read both surfaces synchronously with the draw, before WebGL discards its buffer.
async function observe(page) {
  await page.evaluate(async()=>{
    const {Renderer}=await import('/assets/render/renderer.js');
    const draw=Renderer.prototype.draw;
    Renderer.prototype.draw=function(){ window.renderer=this;draw.call(this); };
    window.pixels=()=>{
      renderer.draw();
      const a=overlay.getContext('2d').getImageData(0,0,overlay.width,overlay.height).data;
      const b=renderer.readback().rgba;
      let red=0,orange=0,ink=0;
      for (let i=0;i<a.length;i+=4) {
        if (a[i]===255 && a[i+1]===66 && a[i+2]===107) red++;
        for (const p of [a,b]) if (p[i]===255 && p[i+1]===178 && p[i+2]===77) orange++;
        if (a[i+3] || b[i]!==9 || b[i+1]!==15 || b[i+2]!==23) ink++;
      }
      return {red,orange,ink};
    };
    document.querySelector('#fit').click();
  });
  await page.waitForFunction(()=>window.renderer);
}

async function load(page,source,doc) {
  const files={'main.lyk':source};
  if (doc) files['eval-config.json']=JSON.stringify(doc);
  const id=await page.evaluate(()=>renderer.scene.recordingId);
  await page.setInputFiles('#files',Object.entries(files).map(([name,text])=>({
    name,mimeType:'text/plain',buffer:Buffer.from(text)})));
  await page.waitForFunction(id=>renderer.scene.recordingId!==id && !document.querySelector('#check').disabled,id);
}

async function find(page) {
  await editorSetCursor(page,'place(box');
  await page.click('#find');
  await page.waitForFunction(()=>renderer.lineHl && pixels().orange>0);
}

async function restart(page,source) {
  await find(page);
  assert.equal(await page.evaluate(()=>renderer.scene.revision),'2');
  await page.evaluate(()=>{
    const post=Worker.prototype.postMessage,timer=window.setTimeout;
    window.setTimeout=(fn,ms,...rest)=>timer(fn,ms===15000?200:ms,...rest);
    Worker.prototype.postMessage=function(msg,...rest) {
      if (msg.method==='checkAll') {
        Worker.prototype.postMessage=post;
        window.setTimeout=timer;
        return;
      }
      post.call(this,msg,...rest);
    };
  });
  await page.click('#tab6');await page.click('#check');
  await page.waitForFunction(()=>state.textContent.includes('timed out'));
  await load(page,source);
  assert.deepEqual(await page.evaluate(()=>[renderer.scene.revision,pixels().orange,renderer.lineHl]),['2',0,null]);
  console.log('watchdog restart r2 to r2, zero residual highlight');
}

async function delayed(page) {
  await page.evaluate(async()=>{
    const {Wasm}=await import('/assets/shells/wasm.js');
    const query=Wasm.prototype.query;
    Wasm.prototype.query=async function(op,args,current) {
      const result=await query.call(this,op,args,current);
      if (op==='pick') {
        Wasm.prototype.query=query;
        await new Promise(resolve=>window.releasePick=resolve);
      }
      return result;
    };
  });
  await clickWorld(page,500,500);
  await page.waitForFunction(()=>window.releasePick);
  if(await editorIsReadOnly(page))await page.click('#editText');
  await editorSetText(page,'invalid !!!\n'+await editorGetText(page));
  await page.keyboard.press('Escape');
  const pos=await page.evaluate(()=>editor.cm.state.selection.main.from);
  await page.evaluate(()=>releasePick());
  await page.waitForFunction(()=>state.textContent==='Recording unavailable');
  assert.deepEqual(await page.evaluate(()=>[renderer.sel,summary.childElementCount,editor.cm.state.selection.main.from,hits.childElementCount]),[null,0,pos,0]);
  console.log('delayed pick dropped after edit and Escape');
}

async function clickWorld(page,x,y) {
  const pos=await page.evaluate(([x,y])=>{
    const {cx,cy,s}=renderer.view;
    return {x:overlay.clientWidth/2+(x-cx)*s,y:overlay.clientHeight/2-(y-cy)*s};
  },[x,y]);
  await page.locator('#overlay').click({position:pos});
}

async function duplicates(page) {
  assert.deepEqual(await page.evaluate(()=>renderer.scene.roots),[1,1,2]);
  await page.locator('#crumb button').nth(1).click();
  await page.waitForFunction(()=>renderer.scene.submission===1);
  await clickWorld(page,500,500);
  await page.waitForFunction(()=>summary.innerText.includes('gen:2'));
  const text=await page.innerText('#summary');
  assert.equal(await page.evaluate(()=>renderer.sel.root),1);
  assert.match(text,/gen:2/);
  assert.match(text,/Cold occurrence[\s\S]*3/);
  console.log('submission 1, gen:2, cold 3');
  await page.click('#tab6');await page.selectOption('#tops','root:0');
  await page.click('#tab6');await page.selectOption('#levelPreset','full');
  await page.click('#check');
  await page.waitForSelector('.violation');
  assert.equal(await page.evaluate(()=>pixels().red),0);
  assert.equal(await page.locator('#intent,#pin').count(),0);
  await clickWorld(page,5500,500);
  await page.waitForFunction(()=>renderer.sel?.path?.length);await page.focus('#overlay');
  await page.keyboard.press('Shift+X');
  await page.waitForSelector('#scope');
  await page.keyboard.press('Shift+B');
  await page.waitForFunction(()=>!renderer.drilled && renderer.submission===1);
  await page.locator('#crumb button').first().click();
  await page.waitForFunction(()=>renderer.scene.submission===0 && pixels().red>0);
}

async function pan(page) {
  await page.click('#precisionToggle');await page.click('[data-engine="direct"]');
  await page.waitForFunction(()=>renderer.scene.coverage && (!renderer.scene.rgbaMode || (renderer.scene.centerDone && !renderer.rgbaSurface?.surface?.done.missing().length)) && pixels().red>0);
  const bounds=await page.locator('#overlay').boundingBox();
  const x=bounds.x+bounds.width/2,y=bounds.y+bounds.height/2;
  // Track the right edge of both the violation contours and the committed coverage on their independent surfaces.
  const edges=()=>page.evaluate(()=>{
    renderer.draw();
    const data=overlay.getContext('2d').getImageData(0,0,overlay.width,overlay.height).data;
    const pixels=renderer.readback().rgba;
    let mark=-1,shape=-1;
    for (let i=0;i<data.length;i+=4) {
      const x=(i/4)%overlay.width;
      if (data[i]===255 && data[i+1]===66 && data[i+2]===107) mark=Math.max(mark,x);
      if (pixels[i]!==pixels[0] || pixels[i+1]!==pixels[1] || pixels[i+2]!==pixels[2]) shape=Math.max(shape,x);
    }
    return [mark,shape];
  });
  const before=await edges();
  assert.ok(before[0]>=0 && before[1]>bounds.width/2);
  await page.mouse.move(x,y);
  await page.mouse.down({button:'middle'});
  await page.mouse.move(x-36,y);
  assert.deepEqual(await edges(),before.map(v=>v-36));
  await page.mouse.up({button:'middle'});
  await page.click('#precisionToggle');await page.click('[data-engine="auto"]');
  await page.waitForFunction(()=>!renderer.scene.coverage);
  console.log('bitmap and assertion both moved 36px before mouseup');
}

async function hidden(page,source,webgl=true) {
  const far=source.replace('place(box((0, 0), (1, 1)), x=2','place(box((0, 0), (1, 1)), x=20000');
  await load(page,far);
  await page.evaluate(()=>{
    const precise=renderer.preciseFrame;
    if (precise) renderer.preciseFrame=function(f){ window.precision=true;return precise.call(this,f); };
    renderer.view={cx:20000500,cy:500,s:0.12};
    overlay.dispatchEvent(new WheelEvent('wheel',{deltaY:0}));
  });
  await page.waitForFunction(()=>renderer.scene.tileView.cx===20000500);
  if (webgl) await page.waitForFunction(()=>window.precision);
  else assert.match(await page.innerText('#backend'),/Canvas 2D/);
  for (const bitmap of [false,true]) {
    if (bitmap) {
      await page.click('#precisionToggle');await page.click('[data-engine="direct"]');
      await page.waitForFunction(()=>renderer.scene.coverage && (!renderer.scene.rgbaMode || renderer.scene.centerDone));
    }
    await clickWorld(page,20000500,500);
    await page.waitForFunction(()=>renderer.sel && pixels().orange>0);
    await editorSetCursor(page,'x=20000');
    await page.click('#find');
    await page.waitForFunction(()=>renderer.lineHl?.structs.size);
    await page.click('#tab4');await page.uncheck('#layers input');
    await page.waitForFunction(()=>!renderer.scene.rgbaMode || (renderer.scene.centerDone && !window.laylarkViewer.state().busy));
    assert.deepEqual(await page.evaluate(()=>[renderer.sel,pixels().ink]),[null,0]);
    await page.check('#layers input');
    await page.keyboard.press('Escape');
    console.log(webgl?'WebGL fallback':'Canvas 2D','20M dbu selection cleared, zero ink, bitmap',bitmap);
  }
}

async function nativeFiles(pageAt,ready,source) {
  const dir=mkdtempSync(join(tmpdir(),'viewer-save-'));
  const entry=join(dir,'main.lyk'),doc=join(dir,'eval-config.json');
  writeFileSync(entry,source);
  writeFileSync(doc,JSON.stringify({...config,roots:{app:{path:'.'},lib:{path:'.'}}}));
  try {
    for (const mode of ['readonly','overlap','editable','configured']) {
      if (mode==='readonly') chmodSync(entry,0o444);
      let valid=source;
      if (mode==='configured') {
        for (const dirName of ['app','lib']) mkdirSync(join(dir,dirName));
        valid=source.replace('A = layer(1, 0)','load("@pdk/main.lyk", "A")');
        writeFileSync(join(dir,'app/main.lyk'),valid);
        writeFileSync(join(dir,'lib/main.lyk'),'from __future__ import laylark_0_2\nA = layer(1, 0)\n');
        writeFileSync(doc,JSON.stringify({...config,roots:{
          app:{path:'app',mounts:{pdk:'lib'}},lib:{path:'lib'}}}));
      }
      const child=spawn(process.env.LAYLARK_CLI,['serve','--ui-dir','viewer/ui',
        ...mode==='overlap' || mode==='configured'?['--config',doc]:[entry]],{stdio:['ignore','pipe','inherit']});
      let page;
      try {
        const url=(await createInterface({input:child.stdout})[Symbol.asyncIterator]().next()).value;
        page=await pageAt(url);
        await ready(page);
        if (mode==='readonly' || mode==='overlap') {
          assert.ok(await page.evaluate(()=>editor.cm.state.readOnly && document.querySelector('#save').disabled));
          const status=await page.waitForResponse(r=>r.url().endsWith('/status'));
          const headers=await status.request().allHeaders();
          const post=(path,data)=>page.request.post(new URL(path,url).href,{data,
            headers:{authorization:headers.authorization,origin:new URL(url).origin}});
          const file=await post('/file',{root:mode==='overlap'?'app':'workspace',file:'main.lyk'});
          assert.equal((await file.json()).readonly,true);
          const denied=await post('/save',{base:(await status.json()).base,text:source});
          assert.equal(denied.status(),403);
          console.log(mode,'/file read only, /save 403');
          continue;
        }
        await page.click('#tab6');await page.click('#check');
        await page.waitForSelector('.violation');
        if(await editorIsReadOnly(page))await page.click('#editText');
        await editorSetText(page,source.replace('A = layer(1, 0)','A = layer(1, 0) !'));
        await page.click('#save');
        await page.waitForFunction(()=>issues.innerText.includes('main.lyk:'));
        assert.match(await page.innerText('#issues'),/E\d.*main\.lyk:2:17/);
        assert.match(await page.innerText('#checkRevision'),/Stale.*r1/);
        await firstLine(page);
        await page.locator('#issues button').first().click();
        assert.deepEqual(await caret(page),[2,17]);
        assert.equal(await page.evaluate(()=>{const s=editor.cm.state;return s.doc.toString()[s.selection.main.from];}),'!');
        if(await editorIsReadOnly(page))await page.click('#editText');
        await editorSetText(page,valid+'\n# recovered');
        await page.click('#save');
        await page.waitForFunction(()=>state.textContent.startsWith('r2') && !document.querySelector('#check').disabled);
        assert.equal(await page.innerText('#issues'),'No diagnostics');
        assert.equal(await page.innerText('#findings'),'');
        console.log(mode,'native diagnostic 1:1 -> 2:17, stale r1, clean r2');
      } finally {
        await page?.close();child.kill();
        if (mode==='readonly') chmodSync(entry,0o644);
      }
    }
  } finally { rmSync(dir,{recursive:true,force:true,maxRetries:3}); }
}
