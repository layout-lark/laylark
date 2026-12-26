import {box, snap} from '../styles/raster.js';

// Canvas transform (top-left origin). Coverage samples use a lower-left origin.
export function projection({cx,cy,s,dpr,w,h},frame) {
  const scale=frame.v.s*frame.dpr/(s*dpr);
  return [scale,0,0,scale,
    (frame.W/2+(cx-frame.v.cx)*frame.v.s)*frame.dpr-w*scale/2,
    (frame.H/2-(cy-frame.v.cy)*frame.v.s)*frame.dpr-h*scale/2];
}

export function tileTransform(tileView, frame, height) {
  const [scale,,,,x,y]=projection(tileView,frame);
  return {scale,x,y:height-y-tileView.h*scale};
}

// Shared by the scissor clear and the top-first reference target.
export function* projectedRects(grid, frame, w, h) {
  const {scale,x,y}=tileTransform(grid,frame,h);
  const X=v=>Math.max(0,Math.min(w,snap(x+v*scale)));
  const Y=v=>Math.max(0,Math.min(h,snap(y+v*scale)));
  for (const [a,b,c,d] of frame.renderedRects) {
    const left=X(a), bottom=Y(b), right=X(c), top=Y(d);
    if (right>left && top>bottom) yield [left,bottom,right,top];
  }
}

// Keep each immutable Block[] as the key for the GPU chunk cache.
export function layerGroups(scene) {
  if (scene.regions) return Array.from(scene.regions.values(), r=>r.layerBlocks);
  return [scene.tileLayers ?? [], ...(scene.partialGroups ?? [])];
}

// Drawing uses separate grids. Texture ownership spans both.
export function residentLayers(scene) {
  const groups = layerGroups(scene);
  for (let prior=scene.backdrop;prior;prior=prior.backdrop) groups.push(...layerGroups(prior));
  return groups.flat();
}

function* visibleBlocks(scene, layers, transform, target, halo) {
  if (!scene.regions && !scene.partialGroups) {
    for (const {l,b} of scene.tiles) if (layers.includes(l)) yield b;
    return;
  }
  const {scale,x,y}=transform;
  for (const group of layerGroups(scene)) for (const l of layers) {
    for (const b of group[l] ?? []) {
      if (x+(b.x+b.w*b.step+halo)*scale<=0 || y+(b.y+b.h*b.step+halo)*scale<=0 ||
          x+(b.x-halo)*scale>=target.w || y+(b.y-halo)*scale>=target.h) continue;
      yield b;
    }
  }
}

// Iterate validated LLDB in wire order, without retaining per-run objects.
export function spans({w,h,data,encoding}, emit) {
  const n=w*h;
  if (!encoding) return emit(0,n);
  if (encoding===1) {
    let i=0;
    while (i<n) {
      if (!(i&7) && !data[i>>3]) { i+=8; continue; }
      if (!(data[i>>3] & (1<<(i&7)))) { i++; continue; }
      const a=i++;
      while (i<n && (data[i>>3] & (1<<(i&7)))) i++;
      emit(a,i);
    }
    return;
  }
  let pos=0,end=0;
  function variable() {
    let v=0,m=1,b;
    do { b=data[pos++]; v+=(b&127)*m; m*=128; } while (b>=128);
    return v;
  }
  while (pos<data.length) {
    const start=end+variable();
    end=start+variable();
    emit(start,end);
  }
}

export const masks={fill:1,frame:30,cross:192,vertex:256,text:32};
export const widen=(width,k)=>Math.max(0,width-1)*k;

// Split on a sample lattice, so a distant corner costs only its own chunk.
// Only straddling blocks need a scan to crop the split pieces.
export function coverageChunks(blocks) {
  const size=512;
  // A world-aligned backend tile need not align with the viewport lattice.
  // Preserve all its planes as one texture, including clipped edge tiles.
  if (blocks.length) {
    const {x,y,w,h,step}=blocks[0];
    if (w<=size && h<=size && blocks.every(b=>b.x===x && b.y===y &&
        b.w===w && b.h===h && b.step===step)) {
      const mask=blocks.reduce((bits,b)=>bits | (1<<b.kind),0);
      return [{x,y,w,h,step,mask,blocks,bytes:w*h*2}];
    }
  }
  const chunks=new Map();
  for (const b of blocks) {
    const t=b.step, x0=Math.floor(b.x/t), y0=Math.floor(b.y/t);
    const dx=b.x-x0*t,dy=b.y-y0*t;
    function add(x,y,right,top) {
      const key=[Math.floor(x/size),Math.floor(y/size),dx,dy,t].join(',');
      let c=chunks.get(key);
      if (!c) {
        c={x,y,dx,dy,right,top,step:t,mask:0,blocks:[]};
        chunks.set(key,c);
      }
      if (c.blocks.at(-1)!==b) c.blocks.push(b);
      c.x=Math.min(x,c.x); c.y=Math.min(y,c.y);
      c.right=Math.max(right,c.right); c.top=Math.max(top,c.top);
      c.mask|=1<<b.kind;
    }
    if (Math.floor(x0/size)===Math.floor((x0+b.w-1)/size) &&
        Math.floor(y0/size)===Math.floor((y0+b.h-1)/size)) {
      // A one-row, two-byte Runs payload gives exact bounds for free.
      if (b.h===1 && b.encoding===2 && b.data.length===2)
        add(x0+b.data[0],y0,x0+b.data[0]+b.data[1],y0+1);
      else add(x0,y0,x0+b.w,y0+b.h);
      continue;
    }
    spans(b,(i,end)=>{
      while (i<end) {
        const col=i%b.w, x=x0+col, y=y0+b.h-1-Math.floor(i/b.w);
        const n=Math.min(end-i,b.w-col,(Math.floor(x/size)+1)*size-x);
        add(x,y,x+n,y+1);
        i+=n;
      }
    });
  }
  return Array.from(chunks.values(),c=>{
    const w=Math.round(c.right-c.x),h=Math.round(c.top-c.y);
    return {...c,x:c.x*c.step+c.dx,y:c.y*c.step+c.dy,w,h,bytes:w*h*2};
  });
}

// Scratch data lives only through texImage2D. Evicted chunks can be reconstructed
// from the same compact LLDB blocks, without touching the transport.
export function packChunk({blocks,x,y,w,h,step}) {
  const pixels=new Uint16Array(w*h);
  for (const b of blocks) {
    const dx=(b.x-x)/step,dy=(b.y-y)/step,bit=1<<b.kind;
    if (!b.encoding) {
      const left=Math.max(0,dx),right=Math.min(w,dx+b.w);
      for (let row=Math.max(0,dy);row<Math.min(h,dy+b.h);row++)
        for (let j=row*w+left,end=row*w+right;j<end;j++) pixels[j]|=bit;
      continue;
    }
    const {data,w:width}=b;
    let row=dy+b.h-1,col=0;
    if (b.encoding===1) {
      for (let i=0;i<data.length;i++) {
        const byte=data[i];
        if (!byte) {
          col+=8;
          while (col>=width) { col-=width; row--; }
          continue;
        }
        for (let mask=1;mask<256 && row>=dy;mask<<=1) {
          const x=dx+col;
          if ((byte&mask) && x>=0 && x<w && row>=0 && row<h) pixels[row*w+x]|=bit;
          if (++col===width) { col=0; row--; }
        }
      }
      continue;
    }
    let fill=false;
    for (let pos=0;pos<data.length;fill=!fill) {
      let n=0,m=1,byte;
      do { byte=data[pos++]; n+=(byte&127)*m; m*=128; } while (byte>=128);
      while (n>0) {
        const len=Math.min(n,width-col);
        if (fill && row>=0 && row<h) {
          const stop=row*w+Math.min(w,dx+col+len);
          for (let j=row*w+Math.max(0,dx+col);j<stop;j++) pixels[j]|=bit;
        }
        n-=len;
        col+=len;
        if (col===width) { col=0; row--; }
      }
    }
  }
  return pixels;
}

// Reference compositing shares the vector target and union stamp for each step.
export function coveragePainter(scene,frame,target,k) {
  const transform=tileTransform(scene.tileView,frame,target.h);
  const {scale,x:tx,y:ty}=transform;
  const X=x=>snap(tx+x*scale),Y=y=>snap(ty+y*scale);
  return (ps,what,brush)=>{
    for (const b of visibleBlocks(scene,ps.layers,transform,target,Math.max(3,widen(ps.width,k)))) {
      if (!(masks[what] & (1<<b.kind))) continue;
      const t=b.step, extra=widen(ps.width,k);
      spans(b,(i,end)=>{
        while (i<end) {
          const col=i%b.w,x=b.x+col*t,y=b.y+(b.h-1-Math.floor(i/b.w))*t;
          if (b.kind===5) {
            box(target,brush,X(x-3),Y(y),X(x+4),Y(y+1));
            box(target,brush,X(x),Y(y-3),X(x+1),Y(y+4));
            i++;
          } else {
            const n=Math.min(end-i,b.w-col);
            box(target,brush,X(x-(b.kind===4?extra:0)),Y(y-(b.kind===1?extra:0)),
              X(x+n*t+(b.kind===3?extra:0)),Y(y+t+(b.kind===2?extra:0)),
              b.kind!==3 && b.kind!==4 && b.kind!==7);
            i+=n;
          }
        }
      });
    }
  };
}
