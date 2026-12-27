import assert from 'node:assert/strict';
import {sample} from '../ui/shells/wasm.js';

export const fourLayers = sample.replace('class Tech', 'C=layer(3,0)\nD=layer(4,0)\nclass Tech')
  .replace('def contact():', 'def contact():\n    place(box((0,0),(2,2)),layer=C)\n    place(box((0,0),(1,1)),layer=D)');
export const denseFourLayers = fourLayers.replace(
  'def contact():',
  'def contact():\n    for k in range(1000):\n        place(box((k*0.01,0),(k*0.01+0.005,1)),layer=C)\n        place(box((k*0.01,1),(k*0.01+0.005,2)),layer=D)\n        place(box((k*0.01,2),(k*0.01+0.005,3)),layer=METAL)\n        place(box((k*0.01,3),(k*0.01+0.005,4)),layer=VIA)'
);

// Exercise the real shaders and reference rasterizer against identical LLDB.
// Read the default framebuffer before the browser discards it.
export async function coverageParity(pageAt, site, _ready) {
  const page = await pageAt(site + '/');
  try {
    await page.waitForFunction(() => !document.getElementById('startup') && !document.body.classList.contains('starting'));
    const result = await page.evaluate(async () => {
      const { WebGLRenderer } = await import('/assets/render/webgl.js');
      const { Canvas2DRenderer } = await import('/assets/render/canvas2d.js');
      const { assemble } = await import('/assets/render/scene.js');
      const canvas = () => Object.assign(document.createElement('canvas'), {width: 531, height: 47});
      const gpu = new WebGLRenderer(canvas(),canvas()), cpu = new Canvas2DRenderer(canvas(),canvas());
      const pass = {entry:0, layers:[0,1], shapes:true, texts:true, fill:0xff4400, opacity:0.5,
        frame:0x22ccff, cross:0xaa00ff, text:{visible:true,color:0x11ff22},
        pattern:0, line:0, width:1, blink:{fill:true,frame:true,cross:true,text:true}};
      const res = {entries:[{visible:true}], layers:[{},{}],passes:[pass,{...pass,opacity:0.25}],
        patterns:[{w:3,h:2,rows:['**.', '.*.']}],lines:['**..*']};
      const blocks=[];
      function tile(kind,x,y,w=1,h=1,step=1) {
        blocks.push({family:1,kind,x,y,w,h,step,encoding:0});
      }
      tile(0,1,1,25,14);
      tile(1,30,15,16); tile(2,30,2,16);
      tile(3,50,2,1,14); tile(4,64,2,1,14);
      tile(5,71,10); tile(6,78,9,18); tile(7,85,3,1,13); tile(8,99,7,3,3);
      tile(1,510,20,2); tile(1,512,20,5); tile(3,511,22,1,10);
      tile(5,512,38); tile(4,512,3,1,10);
      const coarse = [5,8,3,4,1,2,6,7,0].map((kind,i) =>
        ({family:1,kind,x:112+i*16,y:24,w:1,h:1,step:4,encoding:0}));
      const scene = assemble({structs:[{layers:[],texts:[],ranges:[[0,1]],anchor:[0,0]}],
        tiles:[],layers:[{ld:[1,0]},{ld:[2,0]}]},[
        {begin:{target:'tiles'},blocks},
        {begin:{target:'tiles'},blocks:coarse}
      ]);
      // Both backend tile sizes cross the old global split in both axes.
      for (const [side,step] of [[512,4],[256,1]]) {
        const b={family:1,kind:0,x:510*step,y:509*step,w:side,h:side,step,encoding:0};
        const parts=[b,{...b,kind:8}];
        const chunks=gpu.pool.chunks(parts);
        if (chunks.length!==1 || chunks[0].blocks!==parts || chunks[0].bytes!==side*side*2)
          throw Error('Unexpected tile split '+side);
        const count=gpu.pool.lru.size;
        if (!gpu.pool.stage({begin:{target:'tiles'},blocks:parts},42) || gpu.pool.lru.size!==count+1)
          throw Error('Expected one texture '+side);
        gpu.pool.cancel(42);
      }
      // Simultaneous vector geometry over a covered fill must share its stamp.
      scene.structs[0].layers.push({l:0,trisArr:Float64Array.of(-264,-22,-250,-22,-250,-10),triElArr:['0']});
      for (const r of [gpu,cpu]) {
        Object.assign(r,{scene,res,entryVis:[true],vis:[true,true]});
        r.load(scene);
        r.stylesChanged();
      }
      gpu.pool.commit(scene.tileLayers);
      let count=0, worst=0;
      for (const dpr of [1,1.5,2]) for (const width of [1,2,3]) for (const tick of [0,2]) {
        const f = {W:531/dpr,H:47/dpr,dpr,tick,v:{s:1/dpr,cx:0,cy:0},bg:'#000000',
          sel:'#ff0000',ink:'#ffffff',inst:new Map([[0,[[1,0,0,1,0,0]]]]),boxes:[],coverage:true};
        scene.tileView = {...f.v,dpr,w:531,h:47};
        for (const p of res.passes) p.width=width;
        for (const r of [gpu,cpu]) r.paint(f);
        const gl=gpu.gl, error=gl.getError();
        if (error) throw Error('GL error '+error);
        const a=gpu.readback().rgba,b=cpu.readback().rgba;
        for (let i=0;i<a.length;i++) {
          const diff=Math.abs(a[i]-b[i]);
          if (diff>2) throw Error(JSON.stringify({dpr,width,tick,x:(i>>2)%531,y:46-Math.floor(i/4/531),i,a:a[i],b:b[i]}));
          worst=Math.max(worst,diff);
        }
        // A mixed frame must stay visible during a pan without replaying
        // either the vector instances or the tile paint passes.
        gpu.savePan(f);
        if (!gpu.blitPan({...f,v:{...f.v,cx:-6}})) throw Error('Lost mixed frame');
        const shifted=gpu.readback().rgba;
        for (let i=0;i<a.length;i++) {
          if ((i>>2)%531<525 && shifted[i+24]!==a[i]) throw Error('Incorrect pan translation');
        }
        if (gpu.blitPan({...f,v:{...f.v,s:f.v.s*2}})) throw Error('Stale pan scale');
        if (gl.getError()) throw Error('GL error during pan');
        count++;
      }
      // A large world translation at overview scale must stay on WebGL.
      const overview={W:531,H:47,dpr:1,tick:0,v:{s:0.00001,cx:0,cy:0},bg:'#ffffff',
        sel:'#ff0000',inst:new Map([[0,[[1,0,0,1,20_000_000,0]]]]),boxes:[],coverage:false};
      gpu.preciseFrame=()=>{throw Error('Vector overview fell back to CPU');};
      gpu.paint(overview);
      const storage=gpu.instDataBuf;
      gpu.packInstances(overview.inst,0,0,gpu.selInst);
      if (gpu.instDataBuf!==storage || gpu.gl.getError()) throw Error('Instance upload reuse');
      delete gpu.preciseFrame;
      // A single step-4 frame sample already spans four device pixels.
      const border = {family:1,kind:3,x:300,y:20,w:1,h:1,step:4,encoding:0};
      scene.tiles = [{l:0,b:border}];
      scene.tileLayers = [[border]];
      gpu.pool.commit(scene.tileLayers);
      res.passes = [{...pass,line:null,frame:0xffffff}];
      const widths = [];
      for (const width of [1,2,3]) {
        const f = {W:265.5,H:23.5,dpr:2,tick:0,v:{s:0.5,cx:0,cy:0},
          bg:'#000000',sel:'#ff0000',inst:new Map(),boxes:[],coverage:true};
        widths.push([gpu,cpu].map(r => {
          r.res = {...res,passes:[{...res.passes[0],width}]};
          r.stylesChanged();
          r.paint(f);
          const pixels = r.readback().rgba;
          return Array.from({length:531},(_,x)=>pixels[4*(25*531+x)]).filter(Boolean).length;
        }));
      }

      // A confirmed empty area has no texture. Repaint the same scene with
      // different residency to exercise the reference renderer's cache key.
      const empty = {W:531,H:47,dpr:1,tick:0,v:{s:1,cx:0,cy:0},bg:'#ffffff',
        unrendered:'#e8ecf2',sel:'#ff0000',inst:new Map(),boxes:[],coverage:true};
      scene.tileView = {...empty.v,dpr:1,w:531,h:47};
      scene.tiles = [];
      scene.tileLayers = [[]];
      for (const r of [gpu,cpu]) {
        for (const rects of [[],[[10,5,500,30]],null]) {
          r.paint({...empty,coverage:!!rects,renderedRects:rects});
          const data = r.readback().rgba;
          for (let y=0;y<47;y++) for (let x=0;x<531;x++) {
            const i=4*((46-y)*531+x);
            const white=!rects || (rects.length && x>=10 && x<500 && y>=5 && y<30);
            const rgb=white ? [255,255,255] : [232,236,242];
            if (rgb.some((v,j)=>data[i+j]!==v)) throw Error('Bad placeholder '+[r.kind,x,y,rects]);
          }
        }
      }
      // Adjacent immutable regions share the same style pass. Check both
      // sides of the seam and a newly exposed drag margin on a real GPU.
      const fill=x=>({family:1,kind:0,x,y:15,w:4,h:4,step:1,encoding:0});
      scene.regions=new Map([['0,0',{layerBlocks:[[fill(260)]]}],['1,0',{layerBlocks:[[fill(264)]]}]]);
      scene.coverage=true;
      const regional={...empty,renderedRects:[[0,0,264,47],[264,0,531,47]]};
      for (const r of [gpu,cpu]) {
        r.res={...res,passes:[{...pass,pattern:null,fill:0xff0000,opacity:1,blink:null}]};
        r.stylesChanged();
        r.paint(regional);
        const data=r.readback().rgba;
        for (let x=260;x<268;x++) {
          const i=4*((46-16)*531+x);
          if (data[i]!==255 || data[i+1] || data[i+2]) throw Error('Missing region '+[r.kind,x]);
        }
      }
      gpu.savePan(regional);
      if (!gpu.blitPan({...regional,v:{...regional.v,cx:-5}})) throw Error('Missing pan source');
      const margin=gpu.readback().rgba;
      if (margin[0]!==232 || margin[1]!==236 || margin[2]!==242) throw Error('Bad drag margin');
      // A preview replaces only the completed center on an opaque canvas.
      // Compare every byte with the two independent renders, including the
      // unrendered strip exposed by a pan and a half-transparent overlap.
      for (const shift of [0,80]) {
        const grid=scene.tileView;
        const oldBlock={...fill(0),w:132,h:8,y:5,step:4};
        const backdrop={...scene,tileView:{...grid,cx:shift},hasVectorContent:false,
          regions:new Map([['0,0',{rect:[0,0,531,47],settled:new Set([0,1]),layerBlocks:[[oldBlock]]}]])};
        const fresh={...scene,regions:null,partialGroups:[[[{...fill(0),w:531,h:16,y:15}]]],
          hasVectorContent:false};
        const completedTiles=[[200,10,330,36],[40,4,100,27],[342,18,520,44]];
        const images=[];
        for (const r of [gpu,cpu]) {
          r.res={...res,passes:[{...pass,pattern:null,fill:0xff0000,opacity:0.5,blink:null}]};
          r.stylesChanged();
          r.scene=backdrop;
          r.paint({...empty,renderedRects:[[0,0,531,47]]});
          const old=r.readback().rgba;
          r.scene=fresh;
          r.paint(empty);
          const fine=r.readback().rgba;
          r.scene={...fresh,backdrop};
          r.paint({...empty,completedTiles:[]});
          if (r.readback().rgba.some((v,i)=>v!==old[i])) throw Error('Early reveal '+r.kind);
          // Exercise stencil rollover without hundreds of redundant draws.
          let draws=0;
          if (r===gpu) r.drawPassesOn=function(...args) {
            draws++;
            if (this.scene.backdrop && shift) this.ref=254;
            return WebGLRenderer.prototype.drawPassesOn.apply(this,args);
          };
          r.paint({...empty,completedTiles});
          if (r===gpu) {
            delete r.drawPassesOn;
            if (draws!==2) throw Error('Expected one backdrop and one masked pass');
          }
          const actual=r.readback().rgba;
          for (let y=0;y<47;y++) for (let x=0;x<531;x++) {
            const i=4*((46-y)*531+x);
            const expected=completedTiles.some(([a,b,c,d])=>x>=a && x<c && y>=b && y<d) ? fine : old;
            for (let j=i;j<i+4;j++) if (actual[j]!==expected[j])
              throw Error('Wrong preview pixel '+[r.kind,x,y,j,actual[j],expected[j]]);
          }
          if (actual[4*(26*531+220)+1]===255 || actual[4*(34*531+220)+1]!==255)
            throw Error('Missing fine content or background');
          images.push(actual);
          r.scene=scene;
        }
        if (images[0].some((v,i)=>Math.abs(v-images[1][i])>1)) throw Error('Preview parity');
        if (gpu.gl.isEnabled(gpu.gl.SCISSOR_TEST) || gpu.gl.getError()) throw Error('Preview GL state');
      }
      // Zooming out leaves a tiny valid area of the preceding grid. Feed
      // the real preview state machine one layer at a time, then refine.
      const {createCoveragePreview}=await import('/assets/render/progressive.js');
      const area=[0,0,528,44], sample=(pixels,x,y)=>pixels.slice(4*((46-y)*531+x),4*((46-y)*531+x)+3).join();
      for (const r of [gpu,cpu]) {
        r.res={...res,passes:[{...pass,pattern:null,fill:0xff0000,opacity:1,blink:null}]};
        r.stylesChanged();
        const tiny={...scene,regions:null,tiles:[],tileLayers:[[],[]],renderedRects:[[0,0,40,40]],
          tileView:{...scene.tileView,s:4,w:40,h:40},hasVectorContent:false};
        let backdrop=tiny;
        for (const coarse of [true,false]) {
          let image, painted;
          const preview=createCoveragePreview({coarse,backdrop,center:area,unified:true,
            active:()=>[0,1],current:()=>true,paint(tileLayers,partialGroups,completedTiles,old){
              r.scene=painted={...scene,regions:null,tileLayers,partialGroups,completedTiles,
                renderedRects:completedTiles,backdrop:old,streamingCoarse:coarse,hasVectorContent:false};
              r.paint({...empty,completedTiles});
              image=r.readback().rgba;
            }});
          const step=coarse?4:1;
          preview.stagePartial(0,1,area,[{...fill(0),x:coarse?0:320,y:12,w:coarse?132:100,h:5,step}],step);
          await new Promise(requestAnimationFrame);
          if (coarse) {
            if (!image || sample(image,180,23)!=='255,0,0' || sample(image,265,23)!=='255,255,255' ||
                sample(image,180,4)!=='232,236,242') throw Error('Bad coarse projection '+r.kind);
          } else if (image) throw Error('Fine preview replaced coarse prematurely '+r.kind);
          preview.stagePartial(1,1,area,[],step);
          await new Promise(requestAnimationFrame);
          if (sample(image,265,23)!==(coarse?'255,0,0':'255,255,255') || sample(image,350,15)!=='255,0,0' ||
              sample(image,180,4)!=='255,255,255') throw Error('Bad completed replacement '+r.kind);
          backdrop=painted;
          preview.close(true);
        }
        r.scene=scene;
      }
      delete scene.regions;
      // A depth-limited coverage draw populates an empty structure layer map.
      const cell = {layers:[],texts:[],refs:[],bbox:[-30,-20,30,20],ranges:[[0,1]],anchor:[0,0]};
      const shell = {structs:[cell],roots:[0],displayRoot:null,layers:[{ld:[1,0]}],
        tiles:[],coverage:true,hasVectorContent:false,tileView:{cx:0,cy:0,s:1,dpr:1,w:32,h:32}};
      cpu.size = () => ({W:32,H:32,dpr:1});
      cpu.cv.width = cpu.cv.height = 32;
      cpu.res = res;
      cpu.scene = shell;
      cpu.maxDepth = 1;
      res.passes = [{...pass,layers:[0],pattern:null,fill:0xff0000,opacity:1,frame:null,cross:null}];
      cpu.draw();
      if (cell._byLayer?.size !== 0) throw Error('Expected cached empty layer map');
      cpu.scene = assemble({...shell,coverage:false,structs:[{...cell,layers:[],texts:[]}]},[
        {begin:{target:'vectors'},blocks:[{kind:0,node:0,page:0,xy:[-8,-8,8,8],stride:4,ordinals:[0]}]}
      ]);
      cpu.draw();
      const red = cpu.g.getImageData(16,16,1,1).data[0];

      // Exercise the software fallback with real framebuffer blits on any GPU.
      gpu.software = true;
      Object.assign(scene,{roots:[0],displayRoot:null,coverage:true,hasVectorContent:true,vectorLayers:[0]});
      Object.assign(scene.structs[0],{refs:[],bbox:[-30,-20,30,20],texts:[[0,0,0,'Label',0]]});
      res.layers[0] = {entries:[0],text:pass.text};
      gpu.res = res;
      gpu.size = () => ({W:531,H:47,dpr:1});
      gpu.draw();
      const labels = [gpu.lastFrame.texts.length];
      gpu.dragging = true;
      for (const cx of [5,10]) {
        gpu.view = {...gpu.view,cx};
        gpu.draw();
        if (gpu.lastFrame.inst.size) throw Error('Expected framebuffer blit');
        labels.push(gpu.lastFrame.texts.length);
      }
      gpu.clear();
      return {count,worst,bytes:gpu.pool.bytes,widths,red,labels};
    });
    assert.equal(result.count,18);
    assert.equal(result.bytes,0);
    assert.deepEqual(result.widths,[[4,4],[6,6],[8,8]]);
    assert.equal(result.red,255);
    assert.deepEqual(result.labels,[1,1,1]);
    console.log('Coverage WebGL2/CPU 9-plane parity',result);
  } finally { await page.close(); }
}

// Hold real Wasm results at the transport boundary. An intermediate scene
// would be observable here even if two commits happened in the same rAF.
export async function residency(pageAt,site,ready) {
  const page = await pageAt(site + '/?bitmap=1');
  try {
    await page.waitForSelector('#desktopWelcome:not([hidden])');
    // Force the non-RGBA per-layer CoveragePool fallback to test legacy slot residency & coarse preview.
    await page.evaluate(async () => {
      const { Wasm } = await import('/assets/shells/wasm.js');
      Object.defineProperty(Wasm.prototype, 'supportsRgbaStream', { get: () => false, configurable: true });
    });
    await page.setInputFiles('#files', { name: 'main.lyk', mimeType: 'text/plain', buffer: Buffer.from(sample) });
    await ready(page,true);
    await page.evaluate(async () => {
      const { Renderer } = await import('/assets/render/renderer.js');
      const { Wasm } = await import('/assets/shells/wasm.js');
      const draw = Renderer.prototype.draw, commit = Renderer.prototype.setScene;
      const display = Wasm.prototype.display;
      window.monitor = { requests:[], commits:[], cancels:[], walks:0, puts:0 };
      const collect = Renderer.prototype.collect;
      Renderer.prototype.collect = function(...args) {
        monitor.walks++;
        return collect.apply(this,args);
      };
      const put = CanvasRenderingContext2D.prototype.putImageData;
      CanvasRenderingContext2D.prototype.putImageData = function(...args) {
        monitor.puts++;
        return put.apply(this,args);
      };
      Renderer.prototype.draw = function() { window.r = this; draw.call(this); };
      Renderer.prototype.setScene = function(scene,...args) {
        monitor.commits.push(scene.slots.map(s=>s.status));
        return commit.call(this,scene,...args);
      };
      Wasm.prototype.cancelRender = token => monitor.cancels.push(token);
      Wasm.prototype.display = async function(layer,...args) {
        monitor.requests.push(String(layer));
        if (monitor.hold === monitor.requests.length)
          await new Promise(resolve=>{window.resume = resolve;});
        return display.call(this,layer,...args);
      };
      document.getElementById('fit').click();
    });
    await page.waitForFunction(()=>window.r);
    await page.waitForTimeout(300);
    assert.equal(await page.evaluate(()=>monitor.requests.length),0);
    // Model a terminal reduction retaining the available coverage. An
    // interior pan must not restart the whole batch for this same grid.
    await page.evaluate(()=>{
      window.originalSlot=r.scene.slots[0];
      r.scene.slots[0]={...window.originalSlot,status:'reduced'};
    });
    const target=await page.locator('#overlay').boundingBox();
    const x=target.x+target.width/2, y=target.y+target.height/2;
    await page.mouse.move(x,y);
    await page.mouse.down({button:'middle'});
    await page.mouse.move(x-60,y,{steps:5});
    await page.waitForTimeout(230);
    assert.equal(await page.evaluate(()=>monitor.requests.length),0);
    await page.mouse.up({button:'middle'});
    await page.waitForTimeout(300);
    await page.evaluate(()=>{
      r.scene.slots[0]=window.originalSlot;
      document.getElementById('none').click();
      document.getElementById('all').click();
      const solo=document.querySelector('.solo');
      solo.click();
      solo.click();
      const select=document.getElementById('styleChoice');
      select.value='__auto:stipple';
      select.dispatchEvent(new Event('change'));
    });
    await page.waitForTimeout(280);
    assert.deepEqual(await page.evaluate(()=>[monitor.requests.length,monitor.walks,monitor.puts]),[0,0,0]);
    await page.evaluate(()=>{
      window.oldScene=r.scene;
      monitor.hold=2;
    });
    await page.mouse.wheel(0,100);
    await page.waitForFunction(()=>typeof window.resume==='function');
    assert.deepEqual(await page.evaluate(()=>[r.scene===oldScene,monitor.commits.length]),[true,0]);
    await page.evaluate(()=>{resume(); window.resume=null;});
    await page.waitForFunction(()=>monitor.commits.length===1);
    assert.deepEqual(await page.evaluate(()=>monitor.commits[0]),['ready','ready']);
    await page.evaluate(()=>document.querySelectorAll('#layers input')[1].click());
    await page.mouse.wheel(0,-80);
    await page.waitForFunction(()=>monitor.commits.length===2);
    assert.deepEqual(await page.evaluate(()=>monitor.commits[1]),['ready','missing']);
    await page.evaluate(()=>{
      window.resident=r.scene.slots[0];
      monitor.hold=4;
      document.querySelectorAll('#layers input')[1].click();
    });
    // Let the pan debounce expire while the cancelled subset is still pending.
    await page.waitForFunction(()=>typeof window.resume==='function');
    await page.mouse.down({button:'middle'});
    await page.mouse.move(x-50,y);
    await page.mouse.up({button:'middle'});
    await page.waitForTimeout(260);
    await page.evaluate(()=>{resume(); window.resume=null;});
    await page.waitForFunction(()=>monitor.commits.length===3);
    assert.equal(await page.evaluate(()=>r.scene.slots[1].status),'ready');
    assert.deepEqual(await page.evaluate(()=>[monitor.requests,r.scene.slots[0]===resident]),
      [['1,0','2,0','1,0','2,0','2,0'],true]);
    await page.evaluate(()=>{monitor.hold=6;});
    await page.mouse.wheel(0,120);
    await page.waitForFunction(()=>typeof window.resume==='function');
    await page.mouse.wheel(0,90);
    await page.mouse.wheel(0,90);
    await page.evaluate(()=>resume());
    await page.waitForFunction(()=>monitor.commits.length===4);
    assert.deepEqual(await page.evaluate(()=>[monitor.requests.length,monitor.cancels.length,monitor.puts]),[8,2,0]);
    // Lightweight 4-layer Wasm recording skips the coarse pass and publishes one single HD frame.
    await page.setInputFiles('#files',{name:'small4.lyk',mimeType:'text/plain',buffer:Buffer.from(fourLayers)});
    await page.waitForFunction(()=>monitor.commits.length===5);
    assert.deepEqual(await page.evaluate(()=>[monitor.requests.length,monitor.commits[4]]),[12,Array(4).fill('ready')]);
    // A dense 4-layer Wasm recording still publishes one whole coarse frame. Holding the
    // last fine result must leave every preview slot intact.
    await page.evaluate(()=>{monitor.hold=20; window.resume=null;});
    await page.setInputFiles('#files',{name:'coarse.lyk',mimeType:'text/plain',buffer:Buffer.from(denseFourLayers)});
    await page.waitForFunction(()=>typeof window.resume==='function' || !banner.hidden || monitor.commits.length>6);
    assert.deepEqual(await page.evaluate(()=>monitor.commits.slice(5)),[Array(4).fill('preview')]);
    await page.evaluate(()=>resume());
    await page.waitForFunction(()=>monitor.commits.length===7);
    assert.deepEqual(await page.evaluate(()=>monitor.commits[6]),Array(4).fill('ready'));
    console.log('Atomic Wasm presentation, resident edits, 60px overscan, subset fetch and cancellation verified');
  } finally { await page.close(); }
}

// Interrupt the first fine pass and retry at the exact same scale and origin.
export async function retryPreview(page) {
  await page.evaluate(async () => {
    const {Serve} = await import('/assets/shells/serve.js');
    const {Renderer} = await import('/assets/render/renderer.js');
    const display = Serve.prototype.display, commit = Renderer.prototype.setScene;
    Renderer.prototype.setScene = function(...args) {
      window.r = this;
      return commit.apply(this,args);
    };
    Object.defineProperties(overlay,{clientWidth:{value:800},clientHeight:{value:608}});
    Serve.prototype.display = async function(layer,box,scene,bitmap,opts) {
      // Exercise native per-layer reduction on a small fixture (normally >16 MiB).
      scene.hasInventory = true;
      if (opts.step === 1 && layer[0] === 1) {
        if (window.resume) throw Error('Reduce');
        await new Promise(resolve=>{window.resume=resolve;});
      }
      return display.call(this,layer,box,scene,bitmap,opts);
    };
  });
  await page.click('#precisionToggle');
  await page.click('[data-engine="direct"]');
  await page.waitForFunction(()=>typeof window.resume==='function');
  assert.deepEqual(await page.evaluate(()=>{
    window.preview = r.scene;
    return [preview.tileView.w,preview.tileView.h,...preview.slots.map(s=>s.status)];
  }),[1000,760,...Array(4).fill('preview')]);
  await page.evaluate(()=>{
    const view = r.view;
    // Hide layer 4 during the interrupted refinement; re-enabling it on the same grid must fetch step 1.
    document.querySelectorAll('#layers input')[3].click();
    document.getElementById('fit').click();
    r.view = view;
    resume();
  });
  await page.waitForFunction(()=>r.scene!==preview && !r.scene.coarse);
  assert.deepEqual(await page.evaluate(()=>[
    r.scene.slots[0].set===preview.slots[0].set,
    r.scene.slots[3].status,
    ...r.scene.slots.slice(0,3).map(s=>s.set.blocks.length && s.set.begin.step)
  ]),[true,'missing',4,1,1]);
  await page.evaluate(()=>document.querySelectorAll('#layers input')[3].click());
  await page.waitForFunction(()=>r.scene.slots[3].status==='ready');
  assert.equal(await page.evaluate(()=>r.scene.slots[3].set.begin.step),1);
  assert.match(await page.innerText('#banner'),/dense layers .*1\/0/);

  // Force a different grid with layer 4 hidden. Filling just that layer must
  // still report layer 1's reduction from the preceding commit.
  await page.evaluate(()=>document.querySelectorAll('#layers input')[3].click());
  await page.hover('#overlay');
  await page.mouse.wheel(0,100);
  await page.waitForFunction(()=>r.scene.slots[3].status==='missing' && !r.scene.coarse);
  assert.match(await page.innerText('#banner'),/dense layers .*1\/0/);
  await page.evaluate(()=>document.querySelectorAll('#layers input')[3].click());
  await page.waitForFunction(()=>r.scene.slots[3].status==='ready');
  assert.match(await page.innerText('#banner'),/dense layers .*1\/0/);
  console.log('Same-grid retry retained all four layers and subset preserved reduction warning');
}

// Feed the desktop parallel callbacks out of order with real LLDB from the
// worker. Delay DONE to observe the surface while the transaction is private.
export async function parallelPreview(pageAt,site) {
  const page = await pageAt(site+'/host');
  try {
    await page.route('**/assets/boot.js',route=>route.fulfill({contentType:'text/javascript',body:''}));
    await page.goto(site+'/');
    const result = await page.evaluate(async source=>{
      const {start} = await import('/assets/workbench.js');
      const {Wasm} = await import('/assets/shells/wasm.js');
      const {inventory} = await import('/assets/render/scene.js');
      const {Renderer} = await import('/assets/render/renderer.js');
      const session = Object.assign(new Wasm(),{
        desktop:true, supportsParallelRender:true, supportsRgbaStream:false, start:async()=>({}), opened:{kind:'file'},
        syncMenu:async()=>{}, setMenuEnabled(){}, setDirty(){}, setTitle(){}
      });
      let shell, renderer, interrupt=false, restored=false, degrade=false;
      session.record = async input=>{
        const snap=await Wasm.prototype.record.call(session,input);
        shell=inventory(snap);
        // Model a dense scope above the desktop Auto threshold.
        snap.inventory={roots:shell.roots,layers:shell.layers.map(l=>l.ld),
          structs:shell.structs.filter(Boolean).map(s=>({...s,layerElements:[[0,100001]],physical:Object.fromEntries(s.physical)}))};
        return snap;
      };
      const commits=[], previews=[];
      const commit=Renderer.prototype.setScene, preview=Renderer.prototype.previewCoverage;
      Renderer.prototype.setScene=function(scene,...args) {
        renderer=this;
        commits.push(scene.coarse);
        return commit.call(this,scene,...args);
      };
      Renderer.prototype.previewCoverage=function(scene,...args) {
        const old=this.scene;
        preview.call(this,scene,...args);
        if (old!==this.scene) throw Error('Preview replaced committed scene');
        previews.push([commits.length,...Array.from({length:4},(_,i)=>scene.tileLayers[i]?.[0]?.step??0)]);
      };
      const frame=()=>new Promise(requestAnimationFrame);
      const steps=[], progress=[];
      const pill=document.getElementById('renderProgress');
      const widths=()=>[pill.hidden,...Array.from(pill.querySelectorAll('.render-progress-fill'),e=>e.style.width)];
      session.renderLayersParallel=async (jobs,{onLayer,onTile})=>{
        if (!onTile || !jobs.every(j=>j.focusBox && j.coveredBox[0]==='0')) throw Error('Expected unified spiral');
        steps.push(jobs[0].previewStep??1);
        const coarse=!!jobs[0].previewStep;
        if (!interrupt) {
          if (coarse) await new Promise(resolve=>setTimeout(resolve,230));
          await frame();
          progress.push(widths());
          const [x,y,X,Y]=jobs[0].coveredBox.map(Number);
          const half=[x,y,(x+X)/2,Y];
          for (let i=0;i<2;i++) onTile({layerIndex:3,attempt:1,step:coarse?4:1,area:half,blocks:[]});
          await frame();
          progress.push(widths());
        }
        for (const i of [3,1,2,0]) {
          const job=jobs.find(j=>j.layerIndex===i);
          if (!job.bitmap || job.wholeScope) throw Error('Mixed bitmap pass');
          if (degrade && !coarse && i===1) {
            onLayer({layerIndex:i,status:'unsupported',reason:'invalid shape'});
            continue;
          }
          const set=await session.display(job.layer,job.coveredBox,shell,true,{step:job.previewStep??1});
          onLayer({layerIndex:i,status:'ready',set});
          if (!interrupt) { await frame(); progress.push(widths()); }
          if (i===3) {
            await frame();
            if (interrupt && !coarse) {
              const saved=renderer.scene;
              onLayer({status:'cancelled'});
              await frame();
              restored=renderer.scene===saved && saved.coarse;
              return {cancelled:true};
            }
          }
        }
        await new Promise(resolve=>setTimeout(resolve,100));
        await frame();
        return {cancelled:false};
      };
      const bridge=await start(session,false,null,{skipSample:true});
      const loaded=await bridge.loadWorkspace({files:{'main.lyk':source}});
      if (!loaded.ok) throw Error(loaded.error);
      await frame();
      const vectors=renderer.scene.structs.flatMap(s=>s.layers.map(l=>[s.node,l.l]));
      const complete={progress:progress.slice(),reset:widths(),commits:commits.slice(),previews:previews.slice(),vectors,
        steps:steps.slice(),regions:renderer.scene.regions.size,poolLimit:renderer.pool.limit};
      interrupt=true;
      const cancelled=await bridge.loadWorkspace({files:{'second.lyk':source}});
      await frame();
      const afterCancel=widths(), owners=[...renderer.pool.lru.values()];
      interrupt=false;
      degrade=true;
      const before=session.preference;
      await bridge.loadWorkspace({files:{'third.lyk':source}});
      await frame();
      const slots=renderer.scene.slots;
      const partial={status:slots.map(s=>s.status),retained:slots[1].set.begin.step,
        samePreference:session.preference===before,warning:document.querySelector('#banner').textContent,
        layer:renderer.scene.layers[1].ld.join('/'),reset:widths(),
        blocked:await bridge.awaitPresented().then(()=>false,e=>/Incomplete display/.test(e.message))};
      return {...complete,restored,afterCancel,cancelled:!cancelled.ok,owners,partial};
    },fourLayers);
    const pct=['0%','12.5%','25%','50%','75%','100%'];
    assert.deepEqual(result.progress,[...pct.map(v=>[false,v,'0%']),...pct.map(v=>[false,'100%',v])]);
    assert.deepEqual(result.reset,[true,'0%','0%']);
    assert.deepEqual(result.afterCancel,result.reset);
    assert.deepEqual(result.commits,[true,false]);
    assert.deepEqual([result.steps,result.regions,result.poolLimit],[[4,1],1,512*1024*1024]);
    assert.ok(result.previews.some(p=>p.join()==='0,0,0,0,4'));
    assert.ok(!result.previews.some(p=>p.join()==='1,4,4,4,1'));
    assert.deepEqual(result.previews.at(-1),[1,1,1,1,1]);
    assert.deepEqual(result.vectors,[]);
    assert.ok(result.cancelled && result.restored);
    assert.deepEqual(result.partial.status,['ready','reduced','ready','ready']);
    assert.equal(result.partial.retained,4);
    assert.ok(result.partial.samePreference && result.partial.blocked);
    assert.ok(result.partial.warning.includes(result.partial.layer));
    assert.deepEqual(result.partial.reset,result.reset);
    assert.ok(result.owners.length && result.owners.every(owner=>owner===null));
    console.log('Desktop pure bitmap previews and unified coverage verified');
  } finally { await page.close(); }
}

// Hold the fine pass mid-stream to exercise gesture cancellation and reuse.
export async function desktopSurround(pageAt,site) {
  const page = await pageAt(site+'/host');
  try {
    await page.route('**/assets/boot.js',route=>route.fulfill({contentType:'text/javascript',body:''}));
    await page.goto(site+'/?bitmap=1');
    await page.evaluate(async source=>{
      const {start}=await import('/assets/workbench.js');
      const {Wasm}=await import('/assets/shells/wasm.js');
      const {Renderer}=await import('/assets/render/renderer.js');
      const session=Object.assign(new Wasm(),{
        desktop:true, supportsParallelRender:true, supportsRgbaStream:false, start:async()=>({}), opened:{kind:'file'},
        syncMenu:async()=>{}, setMenuEnabled(){}, setDirty(){}, setTitle(){}
      });
      const commit=Renderer.prototype.setScene;
      Renderer.prototype.setScene=function(...args) {
        window.r=this;
        return commit.apply(this,args);
      };
      const m=window.monitor={views:[],calls:[],cancelled:[],previews:[]};
      const paint=Renderer.prototype.previewCoverage;
      Renderer.prototype.previewCoverage=function(scene,...args) {
        m.previews.push(scene.renderedRects);
        return paint.call(this,scene,...args);
      };
      session.view=async v=>{
        m.views.push(v.device_box.map(Number));
        await Wasm.prototype.view.call(session,v);
      };
      session.cancelRender=token=>m.cancelled.push(token);
      session.renderLayersParallel=async (jobs,{onLayer,onTile,renderToken})=>{
        const area=jobs[0].coveredBox.map(Number);
        const step=jobs[0].previewStep??1;
        m.calls.push({area,focus:jobs[0].focusBox.map(Number),renderToken,step});
        if (m.hold && onTile) {
          m.hold=false;
          const [x,y,X,Y]=area, mid=Math.floor((x+X)/2), cy=Math.floor((y+Y)/2);
          const tile=m.full ? [x,y,X-20,Y] : [x,y,mid,Y];
          for (const j of jobs) onTile({layerIndex:j.layerIndex,attempt:1,step:1,area:tile,
            blocks:[{family:1,kind:0,x:mid-80,y:cy-30,w:60,h:60,step:1,encoding:0}]});
          await new Promise(requestAnimationFrame);
          m.held=renderToken;
          await new Promise(resolve=>{window.finishHeld=resolve;});
          return {cancelled:true};
        }
        if (m.calls.length===1) {
          // Simulate a swallowed release without starting a pan.
          const [x,y]=jobs[0].focusBox.map(Number);
          for (const recovery of ['pointermove','contextmenu','visibilitychange']) {
            overlay.dispatchEvent(new PointerEvent('pointerdown',{button:4,buttons:16}));
            const count=m.previews.length;
            onTile({layerIndex:jobs[0].layerIndex,attempt:1,step,area:[x,y,x+4,y+4],
              blocks:[{family:1,kind:0,x,y,w:1,h:1,step,encoding:0}]});
            await new Promise(requestAnimationFrame);
            if (m.previews.length!==count) throw Error('Unexpected staging during pointer hold');
            if (recovery==='visibilitychange') document.dispatchEvent(new Event(recovery));
            else window.dispatchEvent(new PointerEvent(recovery,{buttons:0}));
            await Promise.resolve();
            await new Promise(requestAnimationFrame);
            if (m.previews.length!==count+1) throw Error('Release recovery failed '+recovery);
          }
        }
        for (const j of jobs) onLayer({layerIndex:j.layerIndex,status:'ready',step,
          set:{begin:{target:'tiles',step},blocks:[]}});
        return {cancelled:false};
      };
      const bridge=await start(session,false,null,{skipSample:true});
      const loaded=await bridge.loadWorkspace({files:{'main.lyk':source}});
      if (!loaded.ok) throw Error(loaded.error);
    },sample);
    assert.deepEqual(await page.evaluate(()=>{
      const [x,y,X,Y]=monitor.calls[0].focus;
      const [,,w,h]=monitor.views[0];
      return [x+X===w,y+Y===h,x>=overlay.clientWidth,y>=overlay.clientHeight,
        monitor.calls.map(c=>c.step), monitor.calls.every(c=>String(c.area)===String(monitor.views[0])),
        r.scene.regions.size,r.scene.coarse];
    }),[true,true,true,true,[4,1],true,1,false]);
    const box=await page.locator('#overlay').boundingBox();
    await page.mouse.move(box.x+box.width-1,box.y+box.height-1);
    await page.mouse.down({button:'middle'});
    await page.mouse.move(box.x+1,box.y+1);
    await page.mouse.up({button:'middle'});
    await page.waitForTimeout(400);
    assert.deepEqual(await page.evaluate(()=>[monitor.views.length,monitor.calls.length,
      r.lastFrame.renderedRects.length]),[1,2,1]);
    // Hold a new fine render with a distinctive patch in its completed half.
    await page.evaluate(()=>{ monitor.hold=true; });
    await page.mouse.move(box.x+box.width/2,box.y+box.height/2);
    await page.mouse.wheel(0,-120);
    await page.waitForFunction(()=>window.finishHeld);
    await page.mouse.down({button:'middle'});
    await page.mouse.move(box.x+box.width/2+12,box.y+box.height/2);
    const frozen=await page.evaluate(()=>{
      r.paintFrame();
      const {w,h,rgba}=r.readback();
      const pixel=dx=>4*(Math.floor(h/2)*w+Math.floor(w/2)+dx);
      let colored=0;
      for (let i=pixel(-60);i<pixel(-15);i+=4)
        if (rgba.slice(i,i+3).some((v,j)=>v!==rgba[pixel(40)+j])) colored++;
      return [r.scene.incomplete,r.scene.coarse,!!r.scene.backdrop,!!r.scene.backdrop?.backdrop,
        monitor.cancelled.includes(monitor.held),colored>0,[...r.pool.lru.values()].every(v=>v===null)];
    });
    assert.deepEqual(frozen,[true,false,true,false,true,true,true]);
    await page.evaluate(()=>finishHeld());
    await page.mouse.up({button:'middle'});
    await page.waitForFunction(()=>!r.scene.coarse && !r.scene.backdrop && monitor.views.length>=3);
    assert.equal(await page.evaluate(()=>r.pool.committed.size),0);
    await page.evaluate(()=>{ monitor.hold=monitor.full=true; delete window.finishHeld; });
    await page.mouse.wheel(0,-120);
    await page.waitForFunction(()=>window.finishHeld);
    await page.waitForFunction(()=>!renderProgress.hidden && /Caching surround/.test(renderProgress.textContent));
    const before=await page.evaluate(()=>monitor.calls.length);
    await page.mouse.down({button:'middle'});
    await page.mouse.move(box.x+box.width/2+30,box.y+box.height/2);
    await page.mouse.up({button:'middle'});
    await page.evaluate(()=>finishHeld());
    await page.waitForTimeout(400);
    assert.ok(await page.locator('#renderProgress').isHidden());
    assert.deepEqual(await page.evaluate(()=>[monitor.calls.length,r.scene.incomplete,!!r.scene.backdrop]),[before,true,true]);
    await page.evaluate(()=>laylarkViewer.run('export-png',{}).then(result=>{
      if (!result.ok) throw Error(JSON.stringify(result));
    }));
    console.log('Desktop two-pass surround, resident pan and mid-render drag verified');
  } finally { await page.close(); }
}

// Run the real worker/LLDB decoder behind a monitored desktop transport.
// Inflate one layer's inventory weight without building a huge test design.
export async function atomicDesktop(pageAt, site) {
  const page = await pageAt(site+'/host');
  try {
    await page.route('**/assets/boot.js',route=>route.fulfill({contentType:'text/javascript',body:''}));
    await page.goto(site+'/');
    await page.evaluate(async source => {
      const {start} = await import('/assets/workbench.js');
      const {Wasm} = await import('/assets/shells/wasm.js');
      const {inventory} = await import('/assets/render/scene.js');
      const {Renderer} = await import('/assets/render/renderer.js');
      const session = Object.assign(new Wasm(), {
        desktop:true, supportsParallelRender:true, supportsRgbaStream:false, start:async()=>({}), opened:{kind:'file'},
        syncMenu:async()=>{}, setMenuEnabled(){}, setDirty(){}, setTitle(){},
        savePerformanceSettings:async settings=>settings
      });
      const m = window.monitor = {views:0, calls:[], queries:0, mixed:false, aborts:0, commits:[]};
      session.cancelRender = () => m.aborts++;
      const commit = Renderer.prototype.setScene;
      Renderer.prototype.setScene = function(scene,...args) {
        window.r = this;
        if (scene.coverage && scene.hasVectorContent) m.mixed = true;
        const result = commit.call(this,scene,...args);
        m.commits.push(scene.coverage);
        return result;
      };
      let shell;
      session.record = async input => {
        const snap = await Wasm.prototype.record.call(session,input);
        shell = inventory(snap);
        snap.inventory = {roots:shell.roots, layers:shell.layers.map(l=>l.ld),
          structs:shell.structs.filter(Boolean).map(s=>({...s,
            ...(shell.roots.includes(s.node) ? {layerElements:[[3,60000]]} : {}),
            refs:s.refs.map(r=>({...r,magExact:'1',angleExact:'0'})),
            physical:Object.fromEntries(s.physical)}))};
        return snap;
      };
      session.view = async v => { m.views++; await Wasm.prototype.view.call(session,v); };
      m.sources=[];
      session.query = async (op,args,current) => {
        if (op!=='source') { m.queries++; throw Error('Unexpected backend query '+op); }
        if (!rendererSelected() && !r.context) throw Error('Missing local selection before provenance');
        const src=await Wasm.prototype.query.call(session,op,args,current);
        const loc=src?.trace?.[0]?.source ?? src?.definition;
        m.sources.push({node:args.node,ordinal:args.ordinal,line:loc?.line});
        return src;
      };
      const rendererSelected=()=>!!window.r?.sel;
      session.renderLayersParallel = async (jobs,{onLayer,current}) => {
        m.calls.push(jobs);
        for (const j of jobs) {
          if (!current()) return {cancelled:true};
          if (m.reduce && j.wholeScope) {
            m.reduce = false;
            onLayer({layerIndex:j.layerIndex,status:'reduce'});
            continue;
          }
          const set = await session.display(j.layer,j.coveredBox,shell,j.bitmap,{step:j.previewStep??1});
          onLayer({layerIndex:j.layerIndex,status:'ready',set});
        }
        return {cancelled:false};
      };
      const bridge = window.bridge = await start(session,false,null,{
        skipSample:true, get vectorByteBudget() { return m.limit; }
      });
      const loaded = await bridge.loadWorkspace({files:{'main.lyk':source}});
      if (!loaded.ok) throw Error(loaded.error);
    },fourLayers.replace('@entry', '@cell(name="Outer", tech=Tech)\ndef outer():\n    place(contact())\n\n@entry')
      .replace('def main():\n    place(contact())','def main():\n    place(outer())'));
    const run = (id,args={}) => page.evaluate(async ([id,args])=>{
      const result = await laylarkViewer.run(id,args);
      if (!result.ok) throw Error(id+' '+JSON.stringify(result));
      return result.result;
    },[id,args]);
    const mode = () => page.evaluate(()=>[r.scene.vectorScopeComplete, r.scene.coverage, r.scene.hasVectorContent]);
    const threshold = async n => {
      await page.click('#memPill');
      await page.selectOption('#perfVectorPreset', String(n));
      assert.match(await page.innerText('#perfScopeReadout'), /60,\d{3} elements/);
      await page.click('#perfSaveBtn');
      await page.evaluate(()=>bridge.awaitPresented().then(()=>true));
    };
    const show = (layer,visible) => run('set-layer',{layer:[layer,0],visible});
    assert.deepEqual(await mode(),[true,false,true]);
    await run('set-view',{center:[7000,2000]});
    await run('zoom-in');
    await run('fit');
    await page.setViewportSize({width:1360,height:850});
    await page.waitForTimeout(300);
    await page.focus('#overlay');
    assert.ok(await run('pick',{x:100,y:100,mode:'through'}));
    await page.waitForFunction(()=>monitor.sources.length===1 && monitor.sources[0].line &&
      editor.cm.state.doc.lineAt(editor.cm.state.selection.main.head).number===monitor.sources[0].line);
    assert.ok(await page.evaluate(()=>document.activeElement===overlay && actions.querySelectorAll('button').length>=2));
    await run('select',{cell:'Contact'});
    const selections=await page.evaluate(()=>monitor.sources.length);
    await run('descend',{inPlace:true});
    await page.waitForFunction(n=>monitor.sources.length>n && monitor.sources.at(-1).line &&
      editor.cm.state.doc.lineAt(editor.cm.state.selection.main.head).number===monitor.sources.at(-1).line &&
      editor.cm.state.doc.lineAt(editor.cm.state.selection.main.head).text.includes('place(contact())'),selections);
    await run('ascend',{depth:0});
    const beforeGds=await page.evaluate(()=>{ r.scene.readonlyGds=true; return monitor.sources.length; });
    assert.ok(await run('pick',{x:100,y:100,mode:'through'}));
    await run('select',{cell:'Contact'});
    await run('descend',{inPlace:true});
    await run('ascend',{depth:0});
    assert.equal(await page.evaluate(()=>{ r.scene.readonlyGds=false; return monitor.sources.length; }),beforeGds);
    await show(2,false);
    assert.deepEqual(await page.evaluate(()=>[monitor.views,monitor.calls.length,monitor.queries]),[1,1,0]);
    await threshold(50000);
    assert.deepEqual(await mode(),[false,true,false]);
    await run('zoom-in');
    await run('set-view',{center:[4000,1000]});
    assert.deepEqual(await mode(),[false,true,false]);
    await show(4,false);
    assert.deepEqual(await mode(),[true,false,true]);
    await show(2,true);
    assert.deepEqual(await page.evaluate(()=>monitor.calls.at(-1).map(j=>j.layerIndex)),[1]);
    await show(4,true);
    assert.deepEqual(await mode(),[false,true,false]);
    await threshold(100000);
    assert.deepEqual(await mode(),[true,false,true]);
    await page.evaluate(()=>{monitor.reduce=true;});
    await threshold(250000);
    assert.deepEqual(await mode(),[false,true,false]);
    assert.match(await page.innerText('#banner'),/budget exceeded/i);
    assert.match(await page.getAttribute('#actual','title'),/^Auto · /);
    await run('zoom-out');
    assert.deepEqual(await mode(),[false,true,false]);
    const m = await page.evaluate(()=>monitor);
    assert.ok(!m.mixed && m.calls[0].every(j=>j.wholeScope));
    assert.ok(m.calls.every(batch=>batch.every(j=>j.bitmap && !j.wholeScope) ||
      batch.every(j=>!j.bitmap && j.preferVectors && j.wholeScope)));
    assert.equal(m.calls.filter(batch=>batch[0].wholeScope).length,5);
    await run('set-render-mode',{mode:'coverage'});
    await run('set-depth',{depth:0});
    assert.deepEqual(await mode(),[true,false,true]);
    const depthCalls = await page.evaluate(()=>monitor.views);
    await run('fit');
    assert.equal(await page.evaluate(()=>monitor.views),depthCalls);
    await run('set-depth',{depth:null});
    assert.deepEqual(await mode(),[false,true,false]);
    const vectors = () => run('set-render-mode',{mode:'vectors'});
    const checkFallback = async (action, message, expectedBatches=1) => {
      const before = await page.evaluate(()=>[monitor.calls.length,monitor.commits.length,monitor.aborts]);
      await action();
      const result = await page.evaluate(([calls,commits,aborts])=>{
        const {actual,mode} = laylarkViewer.state().render;
        return {actual,mode,mixed:monitor.mixed,commits:monitor.commits.slice(commits),
          batches:monitor.calls.slice(calls).filter(batch=>batch[0].wholeScope).length,
          aborted:monitor.aborts>aborts};
      },before);
      assert.deepEqual([result.actual,result.mode,result.mixed,result.batches],['coverage','vectors',false,expectedBatches]);
      assert.ok(result.commits.length && result.commits.every(Boolean));
      if (expectedBatches) assert.ok(result.aborted);
      assert.deepEqual(await mode(),[false,true,false]);
      assert.match(await page.innerText('#banner'),message);
      assert.match(await page.getAttribute('#actual','title'),/^Vectors · .*Pure bitmap$/);
    };
    await page.evaluate(()=>{ monitor.reduce=true; });
    await checkFallback(vectors,/Vector memory budget exceeded; switched to pure bitmap/);
    await page.evaluate(()=>{ monitor.limit=1; });
    await checkFallback(vectors,/frontend memory budget; switched to pure bitmap/);
    await page.evaluate(()=>{
      delete monitor.limit;
      const gl = r.gl, get = gl.getParameter.bind(gl);
      gl.getParameter = key => key === gl.MAX_TEXTURE_SIZE ? 1 : get(key);
    });
    await checkFallback(vectors,/GPU MAX_TEXTURE_SIZE limit; switched to pure bitmap/);
    await page.evaluate(()=>{ delete r.gl.getParameter; });
    await show(2,false);
    await vectors();
    assert.match(await page.getAttribute('#actual','title'),/^Vectors · .*Pure vectors$/);
    await page.evaluate(()=>{ monitor.limit=r.scene.vectorBytes; });
    await checkFallback(()=>show(2,true),/frontend memory budget; switched to pure bitmap/);
    await page.evaluate(()=>{
      delete monitor.limit;
      Object.assign(r.scene.inventoryStructs[r.scene.roots[0]],{refsOnDisk:true,refCount:200001});
    });
    await checkFallback(vectors,/Disk references exceed the vector limit; switched to pure bitmap/,0);
    await page.evaluate(()=>{ r.scene.inventoryStructs[r.scene.roots[0]].refsOnDisk=false; });
    await page.evaluate(()=>{
      const root=r.scene.inventoryStructs[r.scene.roots[0]];
      monitor.refs=root.refs;
      root.refs=[{...root.refs[0],cols:1000001,rows:1,dc:[1,0],dr:[0,1]}];
    });
    await checkFallback(vectors,/Expanded instances exceed the vector limit/,0);
    await page.evaluate(()=>{ r.scene.inventoryStructs[r.scene.roots[0]].refs=monitor.refs; });
    await run('set-render-mode',{mode:'vectors'});
    assert.deepEqual(await mode(),[true,false,true]);
    assert.ok(await page.evaluate(async()=>{
      const {localPick}=await import('/assets/render/inspector.js');
      const tiny=Object.assign(Object.create(r),{view:{...r.view,s:0.0001},pickNodes:null});
      return localPick(tiny,r.scene.roots[0],[99,99,101,101],'through').hits.some(h=>h.ordinal!=null);
    }));
    // Model an underestimated traversal on a depth-limited frame, where
    // bitmap fallback is unavailable.
    await page.evaluate(()=>{
      const collect=r.collect;
      r.collect=function(...args) {
        const frame=collect.apply(this,args);
        if (this.maxDepth===0) frame.truncated=true;
        return frame;
      };
    });
    await run('set-depth',{depth:0});
    assert.match(await page.innerText('#banner'),/Visible instances exceed the vector limit/);
    assert.deepEqual(await mode(),[true,false,true]);
    console.log('Desktop atomic routing, subpixel picks, instance warning and budget fallback verified');
  } finally { await page.close(); }
}
