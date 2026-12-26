// Run in an isolated Chrome page after the Worker sample opens. Inject with
// Runtime.evaluate (awaitPromise) so test hooks never enter the shipped UI.
export async function checkBrowser() {
  const {Wasm,sample}=await import('/assets/shells/wasm.js');
  const {Renderer}=await import('/assets/render/renderer.js');
  const {Canvas2DRenderer}=await import('/assets/render/canvas2d.js');
  const $=id=>document.getElementById(id);
  const code=$('code'),overlay=$('overlay');
  const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
  const assert=(ok,label)=>{if (!ok) throw Error(label+' · '+$('state').textContent+' · '+$('issues').textContent);};
  async function until(test,label) {
    for (let i=0;i<120;i++) { if (test()) return; await sleep(50); }
    assert(false,label);
  }
  const render=Wasm.prototype.render,setScene=Renderer.prototype.setScene;
  let r,worker,interrupt=true,bitmap=false;
  Renderer.prototype.setScene=function(...args) { r=this;return setScene.apply(this,args); };
  Wasm.prototype.render=async function(begin,scene) {
    worker=this;
    const result=render.call(this,begin,scene,bitmap);
    if (interrupt) {
      interrupt=false;
      overlay.dispatchEvent(new WheelEvent('wheel',{deltaY:10}));
    }
    return result;
  };
  const edit=text=>{code.value=text;code.dispatchEvent(new Event('input'));};
  const key=key=>document.dispatchEvent(new KeyboardEvent('keydown',{key}));
  const pixels=()=>overlay.getContext('2d').getImageData(0,0,overlay.width,overlay.height).data;
  const count=(data,start,end,match)=>{
    let n=0;
    for(let i=0;i<data.length;i+=4) {
      const x=i/4%overlay.width;
      if(x>=start && x<end && match(data[i],data[i+1],data[i+2],data[i+3])) n++;
    }
    return n;
  };
  const orange=(red,green,blue)=>red>235 && green>145 && green<200 && blue<100;
  try {
    const pair=sample.replace('@entry', '@cell(name="Pair", tech=Tech)\ndef pair():\n    place(contact(), x=30)\n    place(contact(), x=50)\n\n@entry')
      .replace('    place(contact())','    place(pair())');
    edit(pair);
    await until(()=>r && r.scene.revision===worker.stamp.revision,'revision stranded');
    const revision=r.scene.revision;
    $('fit').click();await sleep(550);
    assert(r.scene.revision===worker.stamp.revision,'Fit');
    const click=(x=30500)=>{
      const b=overlay.getBoundingClientRect();
      const clientX=b.left+b.width/2+(x-r.view.cx)*r.view.s;
      const clientY=b.top+b.height/2+(r.view.cy-2500)*r.view.s;
      const event={offsetX:clientX-b.left,offsetY:clientY-b.top,button:0};
      const capture=overlay.setPointerCapture;
      overlay.setPointerCapture=()=>{};
      try { overlay.onpointerdown(event);overlay.onpointerup(event); }
      finally { overlay.setPointerCapture=capture; }
    };
    click();
    await until(()=>r.sel?.els,'vector pick');
    r.draw();
    const rgba=r.readback().rgba;
    const left=count(rgba,0,overlay.width/2,orange),right=count(rgba,overlay.width/2,overlay.width,orange);
    assert(left>0&&!right,'instance isolation '+left+'/'+right);
    click(45000);
    await until(()=>!r.sel,'empty pick');
    key('Enter');await sleep(250);
    assert(r.root===null && !$('actions').childElementCount,'empty pick drill');
    click();
    await until(()=>r.sel?.els,'reselect');
    bitmap=true;
    $('fit').click();
    await until(()=>r.scene.tiles.length,'forced tiles');
    await sleep(100);
    const a=count(pixels(),0,overlay.width/2,orange),b=count(pixels(),overlay.width/2,overlay.width,orange);
    assert(a>0&&!b,'bitmap selection '+a+'/'+b);
    key('Escape');
    const via=code.value.indexOf('place(box((0, 0), (0.6');
    code.setSelectionRange(via,via);
    $('find').click();
    await until(()=>r.lineHl?.structs.size,'coverage search');
    await sleep(100);
    const source=[count(pixels(),0,overlay.width/2,orange),count(pixels(),overlay.width/2,overlay.width,orange)];
    assert(source.every(n=>n>0),'coverage highlights '+source);
    key('Escape');click();
    await until(()=>r.sel?.els,'bitmap pick');
    await sleep(100);
    assert(count(pixels(),0,overlay.width/2,orange)>0,'fresh bitmap selection');
    key('Enter');
    await until(()=>r.scene.displayRoot!=null && r.scene.tiles.length,'drill');
    await sleep(120);
    r.draw();
    const buffer=r.readback().rgba;
    const child=count(buffer,0,overlay.width,(red,green,blue)=>
      red!==buffer[0] || green!==buffer[1] || blue!==buffer[2]);
    assert(child>500 && r.scene.structs[r.root].name==='Contact','child coverage');
    bitmap=false;
    key('Backspace');await sleep(450);
    edit(sample.replace(/    for i[\s\S]*?@entry/,'    place(box((0,0),(1,1)),layer=METAL)\n    place(box((20000,0),(20000.001,0.001)),layer=METAL)\n\n@entry'));
    await until(()=>r.scene.revision!==revision,'large span');
    r.view={cx:20000000.5,cy:0.5,s:120};
    r.draw();
    const gl=r.readback().rgba;
    const cv=document.createElement('canvas');
    cv.width=overlay.width;cv.height=overlay.height;
    const cpu=new Canvas2DRenderer(cv,document.createElement('canvas'));
    Object.assign(cpu,{scene:r.scene,res:r.res,entryVis:r.entryVis});
    cpu.paint(r.lastFrame);
    const ref=cpu.readback().rgba;
    const area=data=>count(data,0,overlay.width,(red,g,b)=>red!==data[0]||g!==data[1]||b!==data[2]);
    assert(area(ref)===14400 && gl.every((x,i)=>x===ref[i]),'precision '+area(gl)+' vs '+area(ref));
    edit(pair.replace('x=30','x=30, angle=90'));
    await until(()=>$('banner').textContent.includes('simplify instance transforms'),'reduction guidance');
    const files=new DataTransfer();
    const config={schema:'laylark.eval_config',schema_version:'0.2',entry_root:'app',
      entry_file:'main.lyk',roots:{app:{path:'app',mounts:{pdk:'lib'}},lib:{path:'lib'}}};
    for (const [path,data] of [
      ['eval-config.json',JSON.stringify(config)],
      ['app/helper.lyk','from __future__ import laylark_0_2\n'],
      ['app/main.lyk','bad !\n'+sample.replace('METAL = layer(1, 0)','load("@pdk/main.lyk", "METAL")')],
      ['lib/main.lyk','from __future__ import laylark_0_2\nMETAL = layer(1, 0)\n']
    ]) {
      const f=new File([data],path.split('/').at(-1));
      Object.defineProperty(f,'webkitRelativePath',{value:'folder/'+path});
      files.items.add(f);
    }
    $('dir').files=files.files;
    $('dir').dispatchEvent(new Event('change'));
    await until(()=>$('issues').textContent.includes('E1-') && code.value.startsWith('bad !'),'E.5 syntax error');
    assert(!code.readOnly && !$('save').disabled,'repair locked');
    const helper=[...$('tree').querySelectorAll('button')].find(b=>b.textContent.includes('helper'));
    assert(helper && !helper.textContent.includes('RO'),'helper locked');
    edit(code.value.slice(6));
    await until(()=>$('banner').hidden && $('tree').textContent.includes('@pdk'),'E.5 workspace');
    const buttons=[...$('tree').querySelectorAll('button')];
    for (const [i,button] of buttons.entries()) {
      button.click();
      const locked=i!==1;
      assert(code.readOnly===locked && $('save').disabled===locked &&
        $('tabs').querySelector('.active').textContent.includes('RO')===locked,'module permissions '+i);
    }
    const previous=$('details').textContent;
    $('find').click();
    await until(()=>!$('incomplete').hidden,'config search');
    const partial=JSON.parse($('incomplete').textContent);
    assert(partial.status==='unavailable' && !('hits' in partial) && previous===$('details').textContent,'unavailable');
    return {source,permissions:buttons.length,search:partial.status,revision,left,right,bitmapLeft:a,bitmapRight:b,child,area:area(gl)};
  } finally {
    Renderer.prototype.setScene=setScene;
    Wasm.prototype.render=render;
  }
}
