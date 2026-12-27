import {rgba} from './palette.js';
import {maxSurfaceSide,splitRing,surfaceBudget} from './rgba.js';

const vs = `#version 300 es
void main(){
  vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
  gl_Position=vec4(p*2.0-1.0,0.0,1.0);
}`;
const fs = `#version 300 es
precision highp float;
precision highp int;
uniform highp sampler2D u_canvas;
uniform ivec2 u_ring;
uniform vec2 u_origin;
uniform float u_scale;
uniform vec3 u_bg;
uniform vec3 u_empty;
uniform int u_dim;
uniform bool u_over;
uniform float u_strength;
out vec4 color;
vec4 readLogical(ivec2 p){
  ivec2 size=textureSize(u_canvas,0);
  ivec2 q=clamp(p,ivec2(0),size-1);
  return texelFetch(u_canvas,(q+u_ring)%size,0);
}
// Decode the three discrete states before filtering. Missing samples
// have zero weight, and background never receives the selection tint.
vec4 sampleAt(ivec2 p){
  vec4 tex=readLogical(p);
  if(tex.a==0.0) return vec4(0);
  if(tex.a<0.75) return vec4(u_bg,1);
  if(u_dim==0) return vec4(tex.rgb,1);
  float s=u_strength;
  vec3 base=tex.rgb;
  if(u_dim!=1) base=mix(base,vec3(dot(base,vec3(0.299,0.587,0.114))),min(1.0,s/0.72));
  vec3 rgb=mix(base,u_bg,u_dim==2?s*0.25/0.72:s);
  float alpha=1.0-(u_dim==2?s*0.15/0.72:s*0.625);
  return vec4(mix(u_bg,rgb,alpha),1);
}
void main(){
  vec2 p=(gl_FragCoord.xy-u_origin)/u_scale;
  if(any(lessThan(p,vec2(0)))||any(greaterThanEqual(p,vec2(textureSize(u_canvas,0))))){
    if(u_over) discard; color=vec4(u_empty,1);return;
  }
  vec4 tex;
  if(u_scale==1.0) tex=sampleAt(ivec2(p));
  else{
    vec2 f=fract(p-0.5);
    ivec2 q=ivec2(floor(p-0.5));
    tex=mix(mix(sampleAt(q),sampleAt(q+ivec2(1,0)),f.x),
      mix(sampleAt(q+ivec2(0,1)),sampleAt(q+ivec2(1)),f.x),f.y);
  }
  if(tex.a==0.0){if(u_over) discard; color=vec4(u_empty,1);return;}
  color=vec4(tex.rgb/tex.a,1);
}`;

export class RingTexture {
  constructor(renderer, { budget = surfaceBudget, maxSide = maxSurfaceSide } = {}) {
    const gl = this.gl = renderer.gl;
    this.program = renderer.program(vs,fs);
    this.u = Object.fromEntries(['canvas','ring','origin','scale','bg','empty','dim','strength','over']
      .map(k=>[k,gl.getUniformLocation(this.program,'u_'+k)]));
    this.maxSide = maxSide;
    this.max = Math.min(maxSide, gl.getParameter(gl.MAX_TEXTURE_SIZE));
    this.limit = budget;
    this.bytes = 0;
  }
  releaseBackdrop() {
    if (!this.backdrop) return;
    this.gl.deleteTexture(this.backdrop.texture);
    this.bytes -= this.backdrop.bytes;
    this.backdrop=null;
  }
  dispose() {
    this.releaseBackdrop();
    if (this.texture) this.gl.deleteTexture(this.texture);
    this.texture = this.surface = null;
    this.bytes = 0;
  }
  available() {
    const s=this.backdrop?.surface ?? this.surface;
    return this.limit - (s ? 4*s.cw*s.ch : 0);
  }
  // Crop only under memory pressure, preserving logical ring order.
  saveCenter(old) {
    const {gl}=this, s=old.surface;
    const [a,b]=s.center, texture=gl.createTexture(), fb=gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,old.texture,0);
    this.bind(texture);
    gl.texStorage2D(gl.TEXTURE_2D,1,gl.RGBA8,s.cw,s.ch);
    for (const [x,y,w,h,offset] of splitRing(s,s.center))
      gl.copyTexSubImage2D(gl.TEXTURE_2D,0,offset%s.cw,Math.floor(offset/s.cw),x,y,w,h);
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);
    gl.deleteFramebuffer(fb);
    gl.deleteTexture(old.texture);
    return {texture,surface:Object.assign(Object.create(s),{bounds:[a,b],w:s.cw,h:s.ch,ring:[0,0]}),bytes:s.cw*s.ch*4};
  }
  install(surface,keep=false) {
    if (keep && this.surface) {
      // Never replace a committed backdrop with a partial zoom preview.
      if (this.backdrop) this.gl.deleteTexture(this.texture);
      else this.backdrop={surface:this.surface,texture:this.texture,bytes:this.bytes};
      if (this.backdrop.bytes+surface.w*surface.h*4>this.limit)
        this.backdrop=this.saveCenter(this.backdrop);
    } else this.dispose();
    this.surface = surface;
    const gl=this.gl;
    this.texture = gl.createTexture();
    this.bind();
    gl.texStorage2D(gl.TEXTURE_2D,1,gl.RGBA8,surface.w,surface.h);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
    this.bytes = surface.w*surface.h*4+(this.backdrop?.bytes ?? 0);
    this.clear([[0,0,surface.w,surface.h]]);
  }
  bind(texture=this.texture) {
    const gl=this.gl;
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D,texture);
  }
  clear(rects) {
    if (!rects.length) return;
    const gl=this.gl, fb=gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,this.texture,0);
    gl.enable(gl.SCISSOR_TEST);
    gl.colorMask(true,true,true,true);
    gl.clearColor(0,0,0,0);
    for (const [x,y,w,h] of rects) {
      gl.scissor(x,y,w,h);
      gl.clear(gl.COLOR_BUFFER_BIT);
    }
    gl.disable(gl.SCISSOR_TEST);
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);
    gl.deleteFramebuffer(fb);
  }
  upload(rect,data) {
    const gl=this.gl;
    this.bind();
    gl.pixelStorei(gl.UNPACK_ROW_LENGTH,rect[2]-rect[0]);
    for (const [x,y,w,h,offset] of splitRing(this.surface,rect))
      gl.texSubImage2D(gl.TEXTURE_2D,0,x,y,w,h,gl.RGBA,gl.UNSIGNED_BYTE,data,offset*4);
    gl.pixelStorei(gl.UNPACK_ROW_LENGTH,0);
  }
  draw(f,dim,strength) {
    if (this.backdrop) this.drawLayer(f,dim,strength,this.backdrop,false);
    this.drawLayer(f,dim,strength,this,!!this.backdrop);
  }
  drawLayer(f,dim,strength,layer,over) {
    const {gl,u}=this, s=layer.surface;
    if (!s) {
      gl.clearColor(...rgba(f.unrendered,1));
      gl.clear(gl.COLOR_BUFFER_BIT);
      return;
    }
    const ratio = f.v.s / s.s * (f.dpr/s.dpr) / s.scale;
    const [x,y] = s.relative(f.v).map((c,i)=>{
      const origin = (i ? gl.drawingBufferHeight : gl.drawingBufferWidth)/2 + (s.bounds[i]-c)*ratio;
      return ratio===1 ? Math.round(origin) : origin;
    });
    gl.disable(gl.BLEND);
    gl.disable(gl.STENCIL_TEST);
    gl.disable(gl.SCISSOR_TEST);
    gl.bindVertexArray(null);
    gl.useProgram(this.program);
    this.bind(layer.texture);
    gl.uniform1i(u.over,+over);
    gl.uniform1i(u.canvas,0);
    gl.uniform2i(u.ring,...s.ring);
    gl.uniform2f(u.origin,x,y);
    gl.uniform1f(u.scale,ratio);
    gl.uniform3fv(u.bg,rgba(f.bg,1).slice(0,3));
    gl.uniform3fv(u.empty,rgba(f.unrendered,1).slice(0,3));
    gl.uniform1i(u.dim,dim);
    gl.uniform1f(u.strength,strength);
    gl.drawArrays(gl.TRIANGLES,0,3);
    gl.enable(gl.BLEND);
  }
}
