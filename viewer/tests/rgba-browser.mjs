import assert from 'node:assert/strict';
import {fourLayers} from './coverage-browser.mjs';

export async function rgbaDesktop(pageAt,site) {
  const page=await pageAt(site+'/host','en-US',1.25);
  try {
    await page.route('**/assets/boot.js',route=>route.fulfill({contentType:'text/javascript',body:''}));
    await page.goto(site+'/?bitmap=1');
    const result=await page.evaluate(async source=>{
      const {start}=await import('/assets/workbench.js');
      const {Wasm}=await import('/assets/shells/wasm.js');
      const {Renderer}=await import('/assets/render/renderer.js');
      const session=Object.assign(new Wasm(),{
        desktop:true,supportsParallelRender:true,supportsRgbaStream:true,start:async()=>({}),opened:{kind:'file'},
        syncMenu:async()=>{},setMenuEnabled(){},setDirty(){},setTitle(){}
      });
      window.session=session;
      session.savePerformanceSettings=async settings=>window.saved=settings;
      session.memoryStats=async()=>({processWorkingSetBytes:1048576,processPrivateBytes:2097152,
        pageCacheHits:3,pageCacheMisses:1,pageCacheRebuilds:2});
      const commit=Renderer.prototype.setScene;
      Renderer.prototype.setScene=function(...args){window.r=this;return commit.apply(this,args);};
      const calls=window.rgbaCalls=[];
      window.styles=[];
      let release;
      session.cancelRender=()=>release?.();
      session.renderRgba=async(q,upload)=>{
        calls.push(q.stage);
        window.lastRequest=q;
        if (q.stage==='center') window.styles.push([q.styleRevision,q.passes.length]);
        if (q.stage==='surround') {
          await new Promise(resolve=>{release=resolve;});
          return {cancelled:true};
        }
        if (window.slowBlink) await new Promise(resolve=>setTimeout(resolve,1700));
        const [x,y,X,Y]=q.rectRelPx;
        const first=[x,y,X,Math.min(y+64,Y)], old=new Uint8Array((X-x)*(first[3]-y)*4).fill(255);
        if (window.blockNext) {
          window.blockNext=false;
          upload({kind:'preview_flush',rect:first,data:old});
          await new Promise(resolve=>{release=resolve;window.blocked=true;});
          window.blocked=false;
          return {cancelled:true};
        }
        if (window.checkZoom) {
          window.checkZoom=false;
          const ring=r.rgbaSurface;
          const y0=y+64*Math.floor((Y-y)/128);
          const strip=[x,y0,X,Math.min(Y,y0+64)];
          const data=new Uint8Array(4*(X-x)*(strip[3]-y0));
          for(let i=0;i<data.length;i+=4) if(i/4%(X-x)>(X-x)/2) data.set([21,141,67,255],i);
          upload({kind:'preview_flush',rect:strip,data,progressDone:1,progressTotal:4});
          await new Promise(resolve=>setTimeout(resolve,255));
          const gl=r.gl;
          ring.draw(r.lastFrame,0,0);
          const pixel=fraction=>{
            const p=new Uint8Array(4);
            gl.readPixels(Math.floor((X-x)*fraction),y0-y+10,1,1,gl.RGBA,gl.UNSIGNED_BYTE,p);
            return Array.from(p);
          };
          const fill=document.querySelector('#renderProgress .fine');
          window.zoomPreview=[ring.backdrop?.texture===window.previousTexture,pixel(.25),pixel(.75),fill.style.width];
          upload({kind:'restart'});
          upload({kind:'final',rect:first,data:old,progressDone:2,progressTotal:4});
          window.retryWidth=fill.style.width;
        }
        upload({kind:'final',rect:first,data:old});
        upload({kind:'preview_flush',rect:first,data:old});
        upload({kind:'restart'});
        upload({kind:'preview_flush',rect:first,data:old});
        for (let b=y;b<Y;b+=64) {
          const t=Math.min(Y,b+64), data=new Uint8Array((t-b)*(X-x)*4);
          for (let i=0;i<data.length;i+=4) {
            const ink=(i/4)%(X-x)<(X-x)/2;
            data.set(ink?[210,80,20,255]:[...q.background,128],i);
          }
          upload({kind:'final',rect:[x,b,X,t],data});
        }
        return {degradedLayers:[],activeEngine:'reference'};
      };
      window.bridge=await start(session,false,null,{skipSample:true});
      const loaded=await bridge.loadWorkspace({files:{'main.lyk':source}});
      if (!loaded.ok) throw Error(JSON.stringify(loaded));
      await bridge.awaitPresented();
      await new Promise(resolve=>setTimeout(resolve,60));
      const gl=r.gl;
      function read(x) {
        const px=new Uint8Array(4);
        gl.readPixels(Math.floor(gl.drawingBufferWidth*x),15,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);
        return [...px];
      }
      r.draw();
      const normal=[read(.25),read(.75)];
      r.rgbaSurface.draw(r.lastFrame,3,.72);
      const dim=[read(.25),read(.75)];
      const png=await laylarkViewer.run('export-png',{});
      const err=gl.getError();
      window.draws=0;
      const draw=gl.drawArrays.bind(gl);
      gl.drawArrays=(...args)=>{window.draws++;draw(...args);};
      return {normal,dim,calls,err,exported:png.ok && png.result.bytes>0,rgba:r.scene.rgbaMode};
    },fourLayers.replace('@entry','@cell(name="Outer", tech=Tech)\ndef outer():\n    place(contact())\n\n@cell(name="Container", tech=Tech)\ndef container():\n    place(outer())\n\n@entry')
      .replace('def main():\n    place(contact())','def main():\n    place(container())'));
    assert.equal(result.rgba,true);
    assert.equal(await page.locator('footer button').count(),2);
    assert.equal(await page.locator('#agentPill:not([hidden])').count(),1);
    assert.equal(await page.textContent('#precisionToggle'),'HD');
    assert.match(await page.getAttribute('#precisionToggle','title'),/8px/);
    const checkPrecisionBox=async(expectedLabel)=>{
      const box=await page.evaluate(()=>{
        const p=document.getElementById('precisionToggle');
        const fit=document.getElementById('fit');
        const bg=document.getElementById('canvasBg');
        const pr=p.getBoundingClientRect();
        return {
          text:p.textContent,
          w:Math.round(pr.width),
          h:Math.round(pr.height),
          fitW:Math.round(fit.getBoundingClientRect().width),
          bgW:Math.round(bg.getBoundingClientRect().width),
          overflow:p.scrollWidth>p.clientWidth+1
        };
      });
      assert.equal(box.text,expectedLabel);
      assert.deepEqual([box.w,box.h,box.fitW,box.bgW,box.overflow],[29,29,29,29,false],`Req D #precisionToggle (${expectedLabel})`);
    };
    await checkPrecisionBox('HD');
    const selected=await page.evaluate(async()=>{
      const {traceSelection,paintSelectedShape}=await import('/assets/render/renderer.js');
      const c=document.createElement('canvas');
      c.width=c.height=48;
      const ctx=c.getContext('2d');
      const ps={entry:0,layers:[0],shapes:true,text:{color:null},fill:0xff8800,opacity:.5,frame:0x44ccff,width:1,pattern:0};
      const renderer={scene:{layers:[{ld:[1,0]}]},sel:{physical:[1,0]},entryVis:[true],
        res:{passes:[ps],patterns:[{w:2,h:1,rows:['*.']}],lines:[]}};
      const f={v:{cx:0,cy:0,s:1},dpr:1,bg:'#000000'};
      const points=[[4,4],[44,4],[44,44],[4,44]];
      ctx.strokeStyle='#ff00ff';
      traceSelection(ctx,points,false,null,1,()=>paintSelectedShape(ctx,renderer,f,points));
      return [12,13].map(x=>[...ctx.getImageData(x,14,1,1).data]);
    });
    // Premultiplied Canvas2D storage rounds half-opacity channels by one.
    assert.ok(selected[0].every((v,i)=>Math.abs(v-[255,136,0,128][i])<=1));
    assert.deepEqual(selected[1],[0,0,0,0]);

    assert.equal(result.err,0);
    assert.equal(result.exported,true);
    assert.deepEqual(result.calls,['center','surround']);
    assert.deepEqual(result.normal[0],[210,80,20,255]);
    assert.deepEqual(result.normal[1],result.dim[1]);
    assert.notDeepEqual(result.normal[0],result.dim[0]);
    await page.waitForTimeout(120);
    const b=await page.locator('#overlay').boundingBox();
    await page.mouse.move(b.x+40,b.y+40);
    await page.evaluate(()=>window.draws=0);
    await page.mouse.down({button:'right'});
    await page.mouse.move(b.x+130,b.y+120,{steps:4});
    await page.waitForTimeout(80);
    assert.equal(await page.evaluate(()=>window.draws),0);
    await page.mouse.up({button:'right'});
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.ok(await page.evaluate(()=>window.draws)>0);
    await page.click('#rulerToggle');
    assert.equal(await page.evaluate(()=>r.rulerState.active),true);
    await page.evaluate(()=>window.draws=0);
    await page.mouse.move(b.x+170,b.y+160,{steps:4});
    await page.waitForTimeout(80);
    assert.equal(await page.evaluate(()=>window.draws),0);
    const restored=await page.evaluate(async()=>{
      const ext=r.gl.getExtension('WEBGL_lose_context');
      if (!ext) return false;
      const old=r.rgbaSurface.surface;
      const event=name=>new Promise(resolve=>r.cv.addEventListener(name,()=>resolve(),{once:true}));
      const lost=event('webglcontextlost');
      ext.loseContext();
      await lost;
      if (!old.done.missing(old.center).length) return false;
      const back=event('webglcontextrestored');
      await new Promise(resolve=>setTimeout(resolve,100));
      ext.restoreContext();
      await back;
      await bridge.awaitPresented();
      return !!r.scene.centerDone && r.rgbaSurface.surface!==old;
    });
    assert.equal(restored,true);
    const switched=await page.evaluate(async()=>{
      const old=window.styles.at(-1);
      document.querySelector('#none').click();
      const retained=!!r.rgbaSurface.texture;
      await bridge.awaitPresented();
      const none=window.styles.at(-1);
      document.querySelector('#all').click();
      await bridge.awaitPresented();
      const all=window.styles.at(-1);
      return retained && none[1]===0 && all[1]>0 && old[0]<none[0] && none[0]<all[0];
    });
    assert.equal(switched,true);
    const beforeBlink=await page.evaluate(()=>{
      window.slowBlink=true;
      return styles.length;
    });
    const ld=await page.evaluate(()=>r.scene.layers[0].ld);
    const layers=Array.from({length:1024},(_,i)=>({source:{ld:[1000+i,0]},color:'pulse'}));
    layers.push({source:{ld},color:'pulse'});
    await page.setInputFiles('#styleFile',{name:'pulse.json',mimeType:'application/json',
      buffer:Buffer.from(JSON.stringify({format:'laylark-layer-styles/1',colors:{
        pulse:{rgb:'#ee3355',blink:true}},layers}))});
    await page.waitForFunction(n=>styles.length>n,beforeBlink);
    await page.waitForFunction(()=>r.scene.centerDone && rgbaCalls.at(-1)==='surround',null,{timeout:6000});
    await page.waitForTimeout(1100);
    assert.deepEqual(await page.evaluate(()=>{
      window.slowBlink=false;
      return [styles.length,r.scene.centerDone,r.blinkTimer===null,r.res.passes.some(p=>p.blink && r.entryVis[p.entry])];
    }),[beforeBlink+1,true,true,true]);
    await page.selectOption('#styleChoice','__auto:stipple');
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    await page.evaluate(()=>{window.previousTexture=r.rgbaSurface.texture;window.checkZoom=true;});
    await page.click('#plus');
    await page.waitForFunction(()=>window.zoomPreview);
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.deepEqual(await page.evaluate(()=>zoomPreview),[true,[210,80,20,255],[21,141,67,255],'25%']);
    assert.equal(await page.evaluate(()=>retryWidth),'50%');
    assert.equal(await page.evaluate(()=>r.rgbaSurface.backdrop),null);
    await page.click('#precisionToggle');
    assert.equal(await page.locator('#precisionMenu .render-options').count(),2);
    assert.equal(await page.locator('#precisionMenu button').count(),8);
    assert.match(await page.getAttribute('#precisionMenu [data-engine="auto"]','title'),/memory allows.*layer bitmaps/);
    assert.deepEqual(await page.locator('#precisionMenu [data-precision]').allTextContents(),['Fine','HD','Light','Minimal']);
    assert.equal(await page.locator('[data-precision="254"]').getAttribute('aria-pressed'),'true');
    await page.click('[data-precision="16"]');
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.equal(await page.evaluate(()=>lastRequest.precisionPx),16);
    await checkPrecisionBox('Light');
    await page.evaluate(()=>document.body.classList.add('viewer-minimal'));
    await page.click('#precisionToggle');
    await page.click('[data-precision="254"]');
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.deepEqual(await page.evaluate(()=>[saved.precisionPx,lastRequest.precisionPx,precisionToggle.textContent]),[254,254,'HD']);
    await page.click('#precisionToggle');
    await page.click('[data-precision="64"]');
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.deepEqual(await page.evaluate(()=>[saved.precisionPx,lastRequest.precisionPx,
      precisionToggle.textContent,precisionMenu.hidden]),[64,64,'Min',true]);
    await checkPrecisionBox('Min');
    await page.click('#precisionToggle');
    await page.keyboard.press('Escape');
    assert.ok(await page.locator('#precisionMenu').isHidden());
    await page.evaluate(()=>document.body.classList.remove('viewer-minimal'));
    await page.click('#precisionToggle');
    await page.click('[data-engine="cached"]');
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.equal(await page.evaluate(()=>lastRequest.engineMode),'cached');
    await page.click('#memPill');
    assert.match(await page.innerText('#memoryLedger'),/75.0%/);
    assert.equal(await page.inputValue('#perfEngineMode'),'cached');
    assert.equal(await page.inputValue('#perfPrecisionPx'),'64');
    assert.deepEqual(await page.locator('#perfPrecisionPx option').allTextContents(),['Fine','HD','Light','Minimal']);
    assert.match(await page.getAttribute('#perfPrecisionPx','title'),/64px/);
    await page.selectOption('#perfEngineMode','vectors');
    assert.ok(await page.isDisabled('#perfPrecisionPx'));
    await page.selectOption('#perfEngineMode','direct');
    await page.selectOption('#perfPrecisionPx','1');
    await page.click('#perfSaveBtn');
    await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    assert.deepEqual(await page.evaluate(()=>[precisionToggle.dataset.mode,precisionToggle.textContent,lastRequest.precisionPx]),['direct','Fine',1]);
    await checkPrecisionBox('Fine');
    await page.evaluate(async()=>{
      const run=async(id,args={})=>{
        const result=await laylarkViewer.run(id,args);
        if (!result.ok) throw Error(JSON.stringify(result));
        await bridge.awaitPresented();
      };
      const outer=r.scene.structs.find(s=>s?.name==='Outer');
      outer.refsOnDisk=true;
      await run('go-cell',{name:'Outer'});
      if (!r.scene.rgbaMode || lastRequest.root!==outer.node || r.root!==outer.node)
        throw Error('disk scope did not enter the requested RGBA root');
      await run('go-cell',{name:'Contact'});
      await run('ascend');
      if (r.root!==outer.node || !r.scene.rgbaMode) throw Error('lost disk parent');
      await run('ascend');
    });
    // Enter a disk-backed root and hold its first patch in flight. The
    // selection must finish before the drag cancels that same request.
    await page.click('#rulerToggle');
    await page.evaluate(()=>{
      window.blockNext=true;
      const query=session.query.bind(session);
      session.query=async(...args)=>{
        const result=await query(...args);
        if (args[0]==='pick') window.pickedWhileBlocked=window.blocked;
        return result;
      };
      window.enter=laylarkViewer.run('go-cell',{name:'Outer'});
    });
    await page.waitForFunction(()=>window.blocked);
    const bounds=await page.locator('#overlay').boundingBox();
    const x=bounds.x+bounds.width/2,y=bounds.y+bounds.height/2;
    await page.mouse.click(x,y);
    await page.waitForFunction(()=>window.pickedWhileBlocked);
    const start=await page.evaluate(()=>{window.draws=0;return r.view.cx;});
    await page.mouse.down();
    await page.mouse.move(x+30,y+10,{steps:3});
    await page.waitForFunction(cx=>window.draws>0 && r.lastFrame.v.cx!==cx && r.lastFrame.v.cx===r.view.cx &&
      !r.scene.centerDone && r.rgbaSurface.surface.root===r.root && !r.rgbaSurface.backdrop,start);
    await page.mouse.up();
    await page.evaluate(async()=>{await window.enter;await bridge.awaitPresented();});
    const kept=await page.evaluate(()=>{
      const gpu=r.rgbaSurface,s=gpu.surface, texture=gpu.texture;
      const next=()=>Object.assign(Object.create(s),{ring:[0,0]});
      gpu.install(next(),true);
      gpu.install(next(),true);
      const full=gpu.backdrop.texture===texture && gpu.backdrop.surface===s;
      gpu.limit=4*(s.w*s.h+s.cw*s.ch);
      gpu.install(next(),true);
      return full && gpu.backdrop.texture!==texture && gpu.backdrop.surface.w===s.cw &&
        gpu.bytes<=gpu.limit && r.gl.getError()===0;
    });
    assert.equal(kept,true);
    const edges=await page.evaluate(()=>{
      const gl=r.gl, gpu=r.rgbaSurface, f=r.lastFrame;
      gpu.install({w:4,h:2,ring:[2,1],bounds:[0,0,4,2],dpr:f.dpr,s:f.v.s/2,scale:1,
        relative:()=>[gl.drawingBufferWidth/4,gl.drawingBufferHeight/4]});
      const data=new Uint8Array([10,50,90,210,20,60,100,220].flatMap(v=>[v,0,0,255]));
      gpu.upload([0,0,4,2],data);
      gpu.draw(f,0,0);
      const read=(x,y)=>{
        const px=new Uint8Array(4);
        gl.readPixels(x,y,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);
        return px[0];
      };
      const edges=[read(0,0),read(7,0),read(0,3),read(7,3),gl.getError()];
      const preview=new Uint8Array(32);
      preview.set([197,13,22,255]);
      gpu.upload([0,0,4,2],preview,true);
      gpu.draw(f,0,0);
      return [...edges,read(2,0),preview[7]];
    });
    assert.deepEqual(edges,[10,210,20,220,0,197,0]);
    await page.evaluate(async()=>{
      const {WebGLRenderer}=await import('/assets/render/webgl.js');
      const {Canvas2DRenderer}=await import('/assets/render/canvas2d.js');
      const canvas=()=>Object.assign(document.createElement('canvas'),{width:96,height:80});
      const renderers=[new WebGLRenderer(canvas(),canvas()),new Canvas2DRenderer(canvas(),canvas())];
      const scene={structs:[{layers:[{l:0,rectsArr:Int32Array.of(-25,-20,25,20),rectElArr:['0']}],
        texts:[],anchor:[0,0]}],layers:[{ld:[1,0]}],tiles:[]};
      const res={entries:[{visible:true}],layers:[{}],patterns:[{w:3,h:2,rows:['**.','..*']}],
        lines:['*..**'],passes:[{entry:0,layers:[0],shapes:true,width:2,opacity:1,pattern:0,line:0,
          fill:0x993322,frame:0x11ccff,text:{visible:false}}]};
      for (const r of renderers) {
        Object.assign(r,{scene,res,entryVis:[true],vis:[true]});
        r.load(scene); r.stylesChanged();
      }
      for(const dpr of [1,1.25,1.5,2]){
        let prior;
        for(const delta of [0,1]){
          const f={W:96/dpr,H:80/dpr,dpr,tick:0,v:{cx:-5*delta,cy:3*delta,s:1/dpr},
            bg:'#000000',sel:'#ffffff',boxes:[],inst:new Map([[0,[[1,0,0,1,0,0]]]])};
          const [gpu,cpu]=renderers.map(r=>{r.paint(f);return r.readback().rgba.slice();});
          if (gpu.some((v,i)=>v!==cpu[i])) throw Error('Vector phase mismatch at DPR '+dpr);
          if(prior)for(let y=0;y<77;y++)for(let x=0;x<91;x++)for(let c=0;c<3;c++){
            if(prior[4*(y*96+x)+c]!==gpu[4*((y+3)*96+x+5)+c])throw Error('Vector phase drift at DPR '+dpr);
          }
          prior=gpu;
        }
      }
    });
    console.log('RGBA ring, dim, export, context restore, visibility and overlay passed');
  } finally { await page.close(); }
}
