// The guest supplies checked numeric tokens, never GLSL source text.
const samplerDecl = (start: number, count: number, dimensions: number) =>
  Array.from({length: count}, (_, i) => {
    const kind = ['2D', 'Cube', '3D'][(dimensions >>> (2*i)) & 3];
    const decl = 'uniform highp sampler' + kind + ' img' + (i+start) + ';';
    if (start !== 0 || i >= 6) return decl;
    const coord = kind === '2D' ? 'xy' : 'xyz';
    return decl + '\n#define legacy' + i + '(p) texture(img' + i + ',(p).' + coord + ')';
  }).join('\n');
const registers = (stage: number) => `
layout(std140) uniform Bank${stage} {
  highp vec4 floats[${stage ? 224 : 256}];
  highp ivec4 integers[16];
  highp ivec4 booleans[4];
} bank${stage};
#define fc bank${stage}.floats
#define ic bank${stage}.integers
#define bc bank${stage}.booleans
`;
const locals = `
  vec4 result=vec4(0.), addr=vec4(0.), pred=vec4(0.), r[32], v[16];
  int fuel=4096;
`;
const attribs = (declare: boolean) => Array.from({length:16}, (_,i) =>
  declare ? `layout(location=${i}) in vec4 attr${i};` : `v[${i}]=attr${i};`).join('\n');
const vertex = (body: string, dimensions: number) => `#version 300 es
precision highp float;
precision highp int;
${body ? attribs(true)+registers(0)+samplerDecl(16,4,dimensions) : `
layout(location=0) in vec4 clip;
layout(location=1) in vec4 bgra;
layout(location=2) in vec2 uv;
layout(location=3) in vec2 uv1;
`}
out vec4 stageIO[10];
out float eye;
uniform float pointSize;
uniform bool inverted;
void main() {
  gl_PointSize=max(pointSize,1.0);
  for(int i=0;i<10;++i)stageIO[i]=vec4(0.,0.,0.,1.);
  ${body ? `
  ${locals}
  ${attribs(false)}
  vec4 pointOut=vec4(1.),fogOut=vec4(-1.);
  stageIO[8]=vec4(1.);
  ${body}
  gl_Position=vec4(result.xy,2.0*result.z-result.w,result.w);
  gl_PointSize=max(pointOut.x,1.0);
  eye=fogOut.x<0.?result.w:fogOut.x;
  ` : `
  gl_Position = vec4(clip.xy,2.0*clip.z-clip.w,clip.w);
  stageIO[8]=bgra.bgra;
  stageIO[0]=vec4(uv,0.,1.);
  stageIO[1]=vec4(uv1,0.,1.);
  eye=clip.w;
  `}
  if(inverted) gl_Position.y=-gl_Position.y;
}`;
const fragment = (body: string, dimensions: number) => `#version 300 es
precision highp float;
precision highp int;
in vec4 stageIO[10];
#define diffuse stageIO[8]
#define tex stageIO[0].xy
#define tex1 stageIO[1].xy
in float eye;
uniform float surfaceHeight;
uniform bool inverted;
${body ? registers(1) : ''}
${samplerDecl(0,body ? 16 : 2,dimensions)}

uniform vec4 bump[8];
uniform vec2 lum[8];
uniform bool textured;
uniform bool textured1;
uniform vec4 factor;
uniform vec4 fog;
uniform vec2 rangeZ;
uniform vec2 fogParams;
uniform ivec3 colorOp,alphaOp;
uniform ivec3 colorOp1,alphaOp1;
uniform int compare;
uniform float ref;
layout(location=0) out vec4 pixel;
layout(location=1) out vec4 target1;
layout(location=2) out vec4 target2;
layout(location=3) out vec4 target3;
vec4 arg(int code,vec4 t,vec4 cur){
  int n=code & 15;
  vec4 v=n==2?t:(n==3?factor:(n==1?cur:diffuse));
  if((code & 16)!=0)v=1.0-v;
  if((code & 32)!=0)v=v.aaaa;
  return v;
}
vec4 combine(ivec3 op,vec4 t,vec4 cur) {
  vec4 a=arg(op.y,t,cur),b=arg(op.z,t,cur);
  if(op.x==1)return cur;
  if(op.x==2)return a;
  if(op.x==3)return b;
  if(op.x==5)return 2.0*a*b;
  if(op.x==6)return 4.0*a*b;
  if(op.x==7)return a+b;
  if(op.x==10)return a-b;
  if(op.x==13)return mix(b,a,t.a);
  return a*b;
}
void main(){
  target1=target2=target3=vec4(0.);
  ${body ? `
  ${locals}
  vec4 tc[6], depthOut=vec4(0.);
  vec2 smRows=vec2(0.);
  ${body}
  vec4 c=result;
  ` : `
  vec4 c=diffuse;
  if(textured){
    vec4 t=texture(img0,tex);
    c=vec4(combine(colorOp,t,diffuse).rgb,combine(alphaOp,t,diffuse).a);
  }
  if(textured1 && colorOp1.x!=1){
    vec4 t1=texture(img1,tex1);
    c=vec4(combine(colorOp1,t1,c).rgb,combine(alphaOp1,t1,c).a);
  }
  `}
  float a=floor(c.a*255.0+0.5);
  if(compare==1 || (compare==2 && a>=ref) || (compare==3 && a!=ref) ||
     (compare==4 && a>ref) || (compare==5 && a<=ref) ||
     (compare==6 && a==ref) || (compare==7 && a<ref))discard;
  if(fogParams.x>0.0) {
    float d=abs(eye)*fogParams.y;
    float visibility=fogParams.x==2048.0 ? exp(-d) : fogParams.x==2049.0 ?
      exp(-d*d) : (rangeZ.y-abs(eye))/(rangeZ.y-rangeZ.x);
    c.rgb=mix(fog.rgb,c.rgb,clamp(visibility,0.,1.));
  } else if(rangeZ.y>rangeZ.x && eye>1.0)
    c.rgb=mix(c.rgb,fog.rgb,clamp((eye-rangeZ.x)/(rangeZ.y-rangeZ.x),0.0,1.0));
  pixel=c;
}`;
function color(n: number): [number, number, number, number] {
  return [((n >>> 16) & 255) / 255, ((n >>> 8) & 255) / 255, (n & 255) / 255, (n >>> 24) / 255];
}
export class DirectX {
  readonly surface = document.createElement('canvas');
  private gl: WebGL2RenderingContext;
  private textures = new Map<number, WebGLTexture>();
  private fbo: WebGLFramebuffer;
  private samplers: WebGLSampler[];
  private msaa?: { target: WebGLFramebuffer; buffers: WebGLRenderbuffer[] };
  private targetSize: [number, number] | null = null;
  private uniforms = new Map<string, WebGLUniformLocation>();
  private program!: WebGLProgram;
  private programs = new Map<string, WebGLProgram>();
  private shaders = ['', ''];
  private dimensions = [0, 0];
  private bump = new Float32Array(32);
  private luminance = new Float32Array(16);
  // std140: 256/224 float4, 16 int4, 16 BOOLs packed into four ivec4.
  // Preserve bits for signed integers, NaNs and boolean values.
  private constants = [256,224].map(n => new Uint32Array(n * 4 + 80));
  private banks: WebGLBuffer[];
  private programmable: WebGLVertexArrayObject;
  private boundAttrs = 0;
  private dirtyShaders = false;
  private dirtyConstants = false;
  private raster?: Uint32Array;
  private fallback: WebGLTexture;
  constructor() {
    const gl = this.surface.getContext('webgl2', {
      alpha: false,
      stencil: true,
      antialias: false,
      preserveDrawingBuffer: true,
    });
    if (!gl) throw Error('WebGL2 is required for Direct3D.');
    this.gl = gl;
    this.programmable = gl.createVertexArray()!;
    this.banks = this.constants.map((values, i) => {
      const buf = gl.createBuffer()!;
      gl.bindBuffer(gl.UNIFORM_BUFFER, buf);
      gl.bufferData(gl.UNIFORM_BUFFER, values, gl.DYNAMIC_DRAW);
      gl.bindBufferBase(gl.UNIFORM_BUFFER, i, buf);
      return buf;
    });
    this.samplers = Array.from({length:20}, () => gl.createSampler()!);
    this.samplers.forEach((sampler, unit) => gl.bindSampler(unit, sampler));
    this.selectProgram();
    this.fbo = gl.createFramebuffer()!;
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    for (let i = 0; i < 4; i++) gl.enableVertexAttribArray(i);
    gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 36, 0);
    gl.vertexAttribPointer(1, 4, gl.UNSIGNED_BYTE, true, 36, 16);
    gl.vertexAttribPointer(2, 2, gl.FLOAT, false, 36, 20);
    gl.vertexAttribPointer(3, 2, gl.FLOAT, false, 36, 28);
    this.fallback = gl.createTexture()!;
    gl.bindTexture(gl.TEXTURE_2D, this.fallback);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.RGBA,
      1,
      1,
      0,
      gl.RGBA,
      gl.UNSIGNED_BYTE,
      new Uint8Array([255, 255, 255, 255]),
    );
  }
  private link() {
    const gl = this.gl;
    const program = gl.createProgram()!;
    for (const [type, src] of [
      [gl.VERTEX_SHADER, vertex(this.shaders[0], this.dimensions[0])],
      [gl.FRAGMENT_SHADER, fragment(this.shaders[1], this.dimensions[1])],
    ] as const) {
      const s = gl.createShader(type)!;
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(s) ?? 'shader');
      gl.attachShader(program, s);
      gl.deleteShader(s);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS))
      throw Error(gl.getProgramInfoLog(program) ?? 'link');
    gl.useProgram(program);
    for (let i = 0; i < this.samplers.length; ++i)
      gl.uniform1i(gl.getUniformLocation(program, 'img'+i), i);
    for (let stage = 0; stage < 2; ++stage) {
      const index = gl.getUniformBlockIndex(program, 'Bank'+stage);
      if (index !== gl.INVALID_INDEX) gl.uniformBlockBinding(program, index, stage);
    }
    return program;
  }
  private selectProgram() {
    const key = this.dimensions.join(',') + ':' + this.shaders.join('\0');
    const gl = this.gl;
    let program = this.programs.get(key);
    if (!program) {
      program = this.link();
      if (this.programs.size >= 128) {
        const first = this.programs.keys().next().value!;
        gl.deleteProgram(this.programs.get(first)!);
        this.programs.delete(first);
      }
      this.programs.set(key, program);
    } else {
      gl.useProgram(program);
    }
    this.program = program;
    this.uniforms.clear();
    this.dirtyShaders = false;
    this.dirtyConstants = true;
  }
  private multisample(samples: number) {
    const gl = this.gl;
    if (this.msaa) {
      gl.deleteFramebuffer(this.msaa.target);
      for (const buffer of this.msaa.buffers) gl.deleteRenderbuffer(buffer);
      this.msaa = undefined;
    }
    if (!samples) return;
    const target = gl.createFramebuffer()!;
    const buffers: WebGLRenderbuffer[] = [];
    gl.bindFramebuffer(gl.FRAMEBUFFER, target);
    // The alpha:false drawing buffer is RGB. A multisample resolve needs
    // matching source and destination formats (RGBA8 fails on Chromium).
    for (const [attachment, format] of [
      [gl.COLOR_ATTACHMENT0, gl.RGB8], [gl.DEPTH_ATTACHMENT, gl.DEPTH_COMPONENT16],
    ]) {
      const rb = gl.createRenderbuffer()!;
      buffers.push(rb);
      gl.bindRenderbuffer(gl.RENDERBUFFER, rb);
      gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, format, this.surface.width, this.surface.height);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, attachment, gl.RENDERBUFFER, rb);
    }
    gl.bindRenderbuffer(gl.RENDERBUFFER, null);
    this.msaa = {target, buffers};
    if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE)
      throw Error('Cannot allocate a multisample backbuffer');
  }

  destroy() {
    this.gl.getExtension('WEBGL_lose_context')?.loseContext();
  }
  private u = (name: string) => {
    if (!this.uniforms.has(name))
      this.uniforms.set(name, this.gl.getUniformLocation(this.program, name)!);
    return this.uniforms.get(name)!;
  };
  // WebGL's default framebuffer cannot take extra color attachments. While
  // D3D9 binds RT1..3 alongside the backbuffer, stage RT0 in a renderbuffer.
  // D3D9 texture coordinate (0,0) addresses the first uploaded row.
  // Render that row at framebuffer y=0. Flip only the canvas copies.
  private inverted = false;
  private mirror = false;
  private backColor?: WebGLRenderbuffer;
  private depth?: WebGLRenderbuffer;
  private depthSize = '';
  private resolveMirror() {
    if (!this.mirror) return;
    const gl = this.gl, {width:w,height:h} = this.surface;
    gl.disable(gl.SCISSOR_TEST);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,this.fbo);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
    gl.blitFramebuffer(0,0,w,h,0,h,w,0,gl.COLOR_BUFFER_BIT,gl.NEAREST);
    gl.bindFramebuffer(gl.FRAMEBUFFER,this.fbo);
  }
  private targets(w: number,h: number,ids: Uint32Array) {
    const gl = this.gl;
    this.resolveMirror();
    this.mirror = false;
    gl.bindFramebuffer(gl.FRAMEBUFFER,this.fbo);
    for (let i=0;i<4;++i) {
      const t = ids[i] ? this.textures.get(ids[i]) : null;
      if (ids[i] && !t) throw Error('Missing D3D9 render target');
      gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0+i,gl.TEXTURE_2D,t ?? null,0);
    }
    this.inverted=ids.some(Boolean);
    gl.frontFace(this.inverted ? gl.CW : gl.CCW);
    if (!this.inverted) {
      this.targetSize = null;
      gl.bindFramebuffer(gl.FRAMEBUFFER,this.msaa?.target ?? null);
      return;
    }
    this.targetSize=[w,h];
    const key=w+'x'+h;
    if (!this.depth) this.depth=gl.createRenderbuffer()!;
    if (this.depthSize!==key) {
      gl.bindRenderbuffer(gl.RENDERBUFFER,this.depth);
      gl.renderbufferStorage(gl.RENDERBUFFER,gl.DEPTH_COMPONENT16,w,h);
      this.depthSize=key;
    }
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.RENDERBUFFER,this.depth);
    if (!ids[0]) {
      this.mirror=true;
      if (!this.backColor) this.backColor=gl.createRenderbuffer()!;
      gl.bindRenderbuffer(gl.RENDERBUFFER,this.backColor);
      gl.renderbufferStorage(gl.RENDERBUFFER,gl.RGB8,w,h);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.RENDERBUFFER,this.backColor);
      gl.drawBuffers([gl.COLOR_ATTACHMENT0]);
      gl.disable(gl.SCISSOR_TEST);
      gl.bindFramebuffer(gl.READ_FRAMEBUFFER,null);
      gl.blitFramebuffer(0,0,w,h,0,h,w,0,gl.COLOR_BUFFER_BIT,gl.NEAREST);
      gl.bindFramebuffer(gl.FRAMEBUFFER,this.fbo);
    }
    gl.bindRenderbuffer(gl.RENDERBUFFER,null);
    gl.drawBuffers(Array.from(ids,(id,i)=>i===0||id?gl.COLOR_ATTACHMENT0+i:gl.NONE));
    if (gl.checkFramebufferStatus(gl.FRAMEBUFFER)!==gl.FRAMEBUFFER_COMPLETE)
      throw Error('Incomplete D3D9 render target set');
  }
  private bindTexture(unit: number, id: number, s: number, t: number, mag: number, minMip: number) {
    const gl = this.gl, sampler = this.samplers[unit];
    const tex = this.textures.get(id);
    if (id && !tex) throw Error('Missing texture ' + id.toString(16));
    gl.activeTexture(gl.TEXTURE0 + unit);
    const kind = (this.dimensions[unit >= 16 ? 0 : 1] >>> (2*(unit % 16))) & 3;
    const target = [gl.TEXTURE_2D, gl.TEXTURE_CUBE_MAP, gl.TEXTURE_3D][kind];
    gl.bindTexture(target, tex ?? (kind ? null : this.fallback));
    const wrap = (mode: number) =>
      mode === 3 ? gl.CLAMP_TO_EDGE : mode === 2 ? gl.MIRRORED_REPEAT : gl.REPEAT;
    const min = (minMip & 255) === 2;
    const mip = minMip >>> 8;
    let filter: number = min ? gl.LINEAR : gl.NEAREST;
    if (mip === 1) filter = min ? gl.LINEAR_MIPMAP_NEAREST : gl.NEAREST_MIPMAP_NEAREST;
    if (mip === 2) filter = min ? gl.LINEAR_MIPMAP_LINEAR : gl.NEAREST_MIPMAP_LINEAR;
    gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_S, wrap(s & 255));
    gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_R, wrap(s >>> 8));
    gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_T, wrap(t));
    gl.samplerParameteri(sampler, gl.TEXTURE_MAG_FILTER, mag === 2 ? gl.LINEAR : gl.NEAREST);
    gl.samplerParameteri(sampler, gl.TEXTURE_MIN_FILTER, filter);
  }
  private draw(data: Uint32Array, i: number) {
    const gl = this.gl,
      u = this.u;
    if (this.dirtyShaders) this.selectProgram();
    if (this.dirtyConstants) {
      for (let i = 0; i < 2; ++i) {
        gl.bindBuffer(gl.UNIFORM_BUFFER, this.banks[i]);
        gl.bufferSubData(gl.UNIFORM_BUFFER, 0, this.constants[i]);
      }
      gl.uniform4fv(u('bump[0]'), this.bump);
      gl.uniform2fv(u('lum[0]'), this.luminance);
      this.dirtyConstants = false;
    }
    const d = data.subarray(i, i + 41);
    const [
      _,
      type,
      count,
      handle,
      x,
      y,
      w,
      h,
      minZBits,
      maxZBits,
      depthCull,
      write,
      zfunc,
      blend,
      src,
      dst,
      test,
      ref,
      cmp,
      factor,
      fog,
      fogColor,
    ] = d;
    void minZBits;
    void maxZBits;
    const floats = new Float32Array(data.buffer, data.byteOffset + i * 4, 41);
    const surfaceH = this.targetSize ? this.targetSize[1] : this.surface.height;
    gl.uniform1f(u('surfaceHeight'), surfaceH);
    gl.uniform1i(u('inverted'), this.inverted ? 1 : 0);
    gl.viewport(x | 0, (this.inverted ? y : surfaceH - y - h) | 0, w, h);
    const state = this.raster;
    gl.uniform1f(u('pointSize'), state ? new Float32Array(state.buffer, state.byteOffset + 12, 1)[0] : 1);
    const params = state && fog ? new Float32Array(state.buffer, state.byteOffset + 36, 2) : null;
    gl.uniform2f(u('fogParams'), params?.[0] ?? 0, params?.[1] ?? 0);
    if (state?.[4]) {
      gl.enable(gl.SCISSOR_TEST);
      gl.scissor(state[5] | 0, state[6] | 0, state[7], state[8]);
    } else gl.disable(gl.SCISSOR_TEST);
    gl.depthRange(floats[8], floats[9]);
    // OpenGL submissions use command 14 for culling and leave this byte zero.
    // targets() reverses frontFace for the Y flip on texture render targets.
    const cull = depthCull >>> 8;
    if (cull === 1) gl.disable(gl.CULL_FACE);
    else if (cull === 2 || cull === 3) {
      gl.enable(gl.CULL_FACE);
      gl.cullFace(cull === 2 ? gl.BACK : gl.FRONT);
    }
    if (depthCull & 255) {
      gl.enable(gl.DEPTH_TEST);
      gl.depthFunc(gl.NEVER + (zfunc || 4) - 1);
    } else gl.disable(gl.DEPTH_TEST);
    gl.depthMask(!!write);
    if (blend) {
      const modes = [
        gl.ZERO,
        gl.ZERO,
        gl.ONE,
        gl.SRC_COLOR,
        gl.ONE_MINUS_SRC_COLOR,
        gl.SRC_ALPHA,
        gl.ONE_MINUS_SRC_ALPHA,
        gl.DST_ALPHA,
        gl.ONE_MINUS_DST_ALPHA,
        gl.DST_COLOR,
        gl.ONE_MINUS_DST_COLOR,
        gl.SRC_ALPHA_SATURATE,
      ];
      gl.enable(gl.BLEND);
      gl.blendFunc(modes[src], modes[dst]);
    } else gl.disable(gl.BLEND);
    const handle1 = d[34];
    gl.uniform1i(u('textured'), handle ? 1 : 0);
    gl.uniform1i(u('textured1'), handle1 ? 1 : 0);
    gl.uniform4fv(u('factor'), color(factor));
    gl.uniform4fv(u('fog'), color(fogColor));
    gl.uniform2f(u('rangeZ'), fog ? floats[22] : 0, fog ? floats[23] : 0);
    gl.uniform1i(u('compare'), test ? cmp : 8);
    gl.uniform1f(u('ref'), ref & 255);
    gl.uniform3i(u('colorOp'), d[24], d[25], d[26]);
    gl.uniform3i(u('alphaOp'), d[27], d[28], d[29]);
    gl.uniform3i(u('colorOp1'), d[35], d[36], d[37]);
    gl.uniform3i(u('alphaOp1'), d[38], d[39], d[40]);
    for (let unit = 0; unit < 2; ++unit) {
      const param = (i: number) => (d[i] >>> (unit * 16)) & 65535;
      this.bindTexture(unit, unit ? handle1 : handle, param(30), param(31), param(32), param(33));
    }
    gl.activeTexture(gl.TEXTURE0);
    const slots = type >>> 8;
    gl.bindVertexArray(slots ? this.programmable : null);
    if (slots && this.boundAttrs !== slots) {
      for (let n = 0; n < slots; ++n) {
        gl.enableVertexAttribArray(n);
        gl.vertexAttribPointer(n,4,gl.FLOAT,false,slots * 16,n * 16);
      }
      for (let n = slots; n < this.boundAttrs; ++n) gl.disableVertexAttribArray(n);
      this.boundAttrs = slots;
    }
    const stride = slots ? slots * 4 : 9;
    gl.bufferData(gl.ARRAY_BUFFER, data.subarray(i + 41, i + 41 + stride * count), gl.STREAM_DRAW);
    gl.drawArrays(
      [0, gl.POINTS, gl.LINES, gl.LINE_STRIP, gl.TRIANGLES, gl.TRIANGLE_STRIP, gl.TRIANGLE_FAN][type & 255],
      0,
      count,
    );
  }
  readPixels(id: number, rect: Uint32Array) {
    const gl = this.gl;
    const [x, y, w, h] = rect;
    if (w > 4096 || h > 4096) throw Error('Invalid pixel read size');
    const rgba = new Uint8Array(w * h * 4);
    if (!id) this.resolveMirror();
    const previous = gl.getParameter(gl.READ_FRAMEBUFFER_BINDING);
    const source = id ? gl.createFramebuffer() : null;
    try {
      gl.bindFramebuffer(gl.READ_FRAMEBUFFER, source);
      if (id) {
        const tex = this.textures.get(id);
        if (!tex || !source) throw Error('Missing readback surface');
        gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
        if (gl.checkFramebufferStatus(gl.READ_FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE)
          throw Error('Incomplete readback surface');
      }
      gl.readPixels(x | 0, y | 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, rgba);
      if (gl.getError() !== gl.NO_ERROR) throw Error('WebGL readback failed');
      return rgba;
    } finally {
      gl.bindFramebuffer(gl.READ_FRAMEBUFFER, previous);
      gl.deleteFramebuffer(source);
    }
  }

  submit(data: Uint32Array, onPresent: (source: HTMLCanvasElement) => void) {
    const gl = this.gl;
    let i = 0;
    while (i < data.length) {
      const op = data[i++];
      if (op === 1) {
        if (this.targetSize) {
          gl.deleteFramebuffer(this.fbo);
          this.fbo = gl.createFramebuffer()!;
        }
        this.mirror=false;
        this.inverted=false;
        this.bump.fill(0);
        this.luminance.fill(0);
        this.dirtyConstants = true;
        this.multisample(0);
        this.raster = undefined;
        gl.disable(gl.SCISSOR_TEST);
        gl.disable(gl.CULL_FACE);
        gl.disable(gl.STENCIL_TEST);
        gl.disable(gl.POLYGON_OFFSET_FILL);
        gl.stencilMask(255);
        gl.frontFace(gl.CCW);
        gl.colorMask(true, true, true, true);
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        this.targetSize = null;
        this.surface.width = data[i++];
        this.surface.height = data[i++];
      } else if (op === 2) {
        const mask = data[i++],
          bg = data[i++],
          z = new Float32Array(data.buffer, data.byteOffset + i++ * 4, 1)[0];
        const [x, y, w, h] = data.subarray(i, i + 4);
        i += 4;
        gl.enable(gl.SCISSOR_TEST);
        gl.scissor(x, this.inverted ? y : (this.targetSize?.[1] ?? this.surface.height) - y - h, w, h);
        gl.clearColor(...color(bg));
        gl.clearDepth(z);
        gl.depthMask(true);
        gl.clear((mask & 1 ? gl.COLOR_BUFFER_BIT : 0) | (mask & 2 ? gl.DEPTH_BUFFER_BIT : 0) |
          (mask & 4 ? gl.STENCIL_BUFFER_BIT : 0));
        gl.disable(gl.SCISSOR_TEST);
      } else if (op === 3) {
        this.resolveMirror();
        if (this.msaa) {
          const {width: w, height: h} = this.surface;
          gl.bindFramebuffer(gl.READ_FRAMEBUFFER, this.msaa.target);
          gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, null);
          gl.blitFramebuffer(0, 0, w, h, 0, 0, w, h, gl.COLOR_BUFFER_BIT, gl.NEAREST);
          gl.bindFramebuffer(gl.FRAMEBUFFER, this.targetSize ? this.fbo : this.msaa.target);
        }
        const err = gl.getError();
        if (err) throw Error('WebGL error ' + err);
        onPresent(this.surface);
      } else if (op === 14) {
        // Do not hold a view of guest memory across a WASM call or memory.grow.
        this.raster = data.slice(i, i + 25);
        const [mask, face, winding] = this.raster;
        const st = this.raster;
        i += 25;
        gl.stencilMask(st[17]);
        gl.clearStencil(st[21]);
        if (st[13]) {
          gl.enable(gl.STENCIL_TEST);
          gl.stencilFunc(st[14], st[15], st[16]);
          gl.stencilOp(st[18], st[19], st[20]);
        } else gl.disable(gl.STENCIL_TEST);
        if (st[22]) {
          const bias = new Float32Array(st.buffer, 23*4, 2);
          gl.enable(gl.POLYGON_OFFSET_FILL);
          gl.polygonOffset(bias[0], bias[1]);
        } else gl.disable(gl.POLYGON_OFFSET_FILL);
        gl.colorMask(!!(mask & 1), !!(mask & 2), !!(mask & 4), !!(mask & 8));
        gl.frontFace(winding);
        if (face) {
          gl.enable(gl.CULL_FACE);
          gl.cullFace(face);
        } else gl.disable(gl.CULL_FACE);
      } else if (op === 15) {
        const [id, level, x, y, w, h] = data.subarray(i, i + 6);
        i += 6;
        gl.bindTexture(gl.TEXTURE_2D, this.textures.get(id)!);
        gl.texSubImage2D(gl.TEXTURE_2D, level, x, y, w, h, gl.RGBA, gl.UNSIGNED_BYTE,
          new Uint8Array(data.buffer, data.byteOffset + 4 * i, 4 * w * h));
        i += w * h;
      } else if (op === 21) {
        const unit = data[i++], key = data[i++];
        const value = new Float32Array(data.buffer, data.byteOffset + 4*i++, 1)[0];
        if (key <= 10) this.bump[4*unit + key - 7] = value;
        else this.luminance[2*unit + key - 22] = value;
        this.dirtyConstants = true;
      } else if (op === 22) {
        const dimensions = data[i++];
        if (dimensions !== this.dimensions[1]) {
          this.dimensions[1] = dimensions;
          this.dirtyShaders = true;
        }
      } else if (op === 20) {
        const [id, flags, level, w, h, planes] = data.subarray(i, i+6);
        const kind = flags & 255, signed = (flags & 0x100) !== 0;
        const format = signed ? gl.RGBA8_SNORM : gl.RGBA8;
        const type = signed ? gl.BYTE : gl.UNSIGNED_BYTE;
        i += 6;
        const t = this.textures.get(id) ?? gl.createTexture()!;
        this.textures.set(id, t);
        const target = kind === 2 ? gl.TEXTURE_2D : kind === 3 ? gl.TEXTURE_CUBE_MAP : gl.TEXTURE_3D;
        gl.bindTexture(target, t);
        gl.texParameteri(target, gl.TEXTURE_MAX_LEVEL, level);
        const offset = data.byteOffset + i*4, size = w*h*planes*4;
        const bytes = signed ? new Int8Array(data.buffer, offset, size) : new Uint8Array(data.buffer, offset, size);
        if (kind === 2) {
          gl.texImage2D(target, level, format, w, h, 0, gl.RGBA, type, bytes);
        } else if (kind === 3) {
          for (let face = 0; face < 6; ++face) {
            gl.texImage2D(gl.TEXTURE_CUBE_MAP_POSITIVE_X + face, level, format,
              w, h, 0, gl.RGBA, type, bytes, face*w*h*4);
          }
        } else {
          gl.texImage3D(target, level, format, w, h, planes, 0, gl.RGBA, type, bytes);
        }
        i += w*h*planes;
      } else if (op === 4 || op === 13 || op === 16) {
        const id = data[i++],
          level = op === 4 ? 0 : data[i++],
          max = op === 16 ? data[i++] : level,
          w = data[i++],
          h = data[i++];
        const t = this.textures.get(id) ?? gl.createTexture()!;
        this.textures.set(id, t);
        gl.bindTexture(gl.TEXTURE_2D, t);
        // Upload commands are ordered from level zero up. Partial chains
        // stay sampleable by limiting the highest accessible mip.
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAX_LEVEL, max);
        gl.texImage2D(
          gl.TEXTURE_2D,
          level,
          gl.RGBA,
          w,
          h,
          0,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          new Uint8Array(data.buffer, data.byteOffset + 4 * i, 4 * w * h),
        );
        i += w * h;
      } else if (op === 5) {
        const id = data[i++];
        gl.deleteTexture(this.textures.get(id) ?? null);
        this.textures.delete(id);
      } else if (op === 6) {
        const quad = new Uint32Array(41 + 36);
        quad.set([
          7,
          5,
          4,
          data[i++],
          0,
          0,
          this.surface.width,
          this.surface.height,
          0,
          0x3f800000,
        ]);
        quad.set([2, 2, 1, 2, 2, 1, 3, 3, 1, 1], 24);
        const f = new Float32Array(quad.buffer);
        for (let k = 0; k < 4; k++) {
          const x = k & 1,
            y = k >> 1;
          f.set([2 * x - 1, 1 - 2 * y, 0, 1, 0, x, y, x, y], 41 + 9 * k);
        }
        this.draw(quad, 0);
      } else if (op === 19) {
        this.targets(data[i],data[i+1],data.subarray(i+2,i+6));
        i += 6;
      } else if (op === 18) {
        this.bindTexture(data[i], data[i+1], data[i+2], data[i+3], data[i+4], data[i+5]);
        gl.activeTexture(gl.TEXTURE0);
        i += 6;
      } else if (op === 7 || op === 17) {
        this.draw(data, i - 1);
        i += 40 + data[i + 1] * (op === 17 ? (data[i] >>> 8) * 4 : 9);
      } else if (op === 8) {
        const id = data[i++],
          w = data[i++],
          h = data[i++];
        if (!id) {
          gl.bindFramebuffer(gl.FRAMEBUFFER, this.msaa?.target ?? null);
          this.targetSize = null;
        } else {
          let t = this.textures.get(id);
          if (!t) {
            t = gl.createTexture()!;
            this.textures.set(id, t);
            gl.bindTexture(gl.TEXTURE_2D, t);
            gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAX_LEVEL, 0);
            gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
          }
          gl.bindFramebuffer(gl.FRAMEBUFFER, this.fbo);
          gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
          this.targetSize = [w, h];
        }
      } else if (op === 9) {
        this.multisample(data[i++]);
      } else if (op === 10) {
        // Only the bounded translator in dx/shader.rs produces these strings.
        const stage = data[i++], length = data[i++];
        this.dimensions[stage] = data[i++];
        this.shaders[stage] = new TextDecoder().decode(new Uint8Array(data.buffer, data.byteOffset + i * 4, length));
        i += Math.ceil(length / 4);
        this.dirtyShaders = true;
      } else if (op === 11) {
        const index = data[i++], stage = index & 1;
        const width = index >= 4 ? 1 : 4;
        const dst = this.constants[stage];
        const base = index < 2 ? 0 : dst.length - (index < 4 ? 80 : 16);
        const first = base + data[i++] * width, length = data[i++] * width;
        dst.set(data.subarray(i, i + length), first);
        i += length;
        this.dirtyConstants = true;
      } else if (op === 12) {
        this.shaders.fill('');
        this.dimensions.fill(0);
        for (const bank of this.constants) bank.fill(0);
        this.dirtyShaders = true;
      } else throw Error('Unknown Direct3D command ' + op);
    }
  }
}
