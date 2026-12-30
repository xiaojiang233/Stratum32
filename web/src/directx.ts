// WebGL2 fixed-function and Shader Model 2 backend. The guest owns every texture and vertex.
// The visible 2D canvas remains the input surface for both display modes.
const vertex = (body: string) => `#version 300 es
layout(location=0) in vec4 clip;
layout(location=1) in vec4 bgra;
layout(location=2) in vec2 uv;
layout(location=3) in vec2 uv1;
out vec4 diffuse;
out vec2 tex;
out vec2 tex1;
out float eye;
uniform vec4 vc[256];
uniform float pointSize;
void main() {
  gl_PointSize=max(pointSize,1.0);
  ${body ? `
  vec4 result=vec4(0.), col=bgra.bgra, coord=vec4(uv,0.,1.), coord1=vec4(uv1,0.,1.);
  vec4 r[12];
  ${body}
  gl_Position=vec4(result.xy,2.0*result.z-result.w,result.w);
  diffuse=col; tex=coord.xy; tex1=coord1.xy; eye=result.w;
  ` : `
  gl_Position = vec4(clip.xy,2.0*clip.z-clip.w,clip.w);
  diffuse=bgra.bgra; tex=uv; tex1=uv1; eye=clip.w;
  `}
}`;
const fragment = (body: string) => `#version 300 es
precision highp float;
in vec4 diffuse;
in vec2 tex;
in vec2 tex1;
in float eye;
uniform vec4 pc[32];
uniform sampler2D image;
uniform sampler2D image1;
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
out vec4 pixel;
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
  ${body ? `
  vec4 result=vec4(0.), r[12];
  ${body}
  vec4 c=result;
  ` : `
  vec4 c=diffuse;
  if(textured){
    vec4 t=texture(image,tex);
    c=vec4(combine(colorOp,t,diffuse).rgb,combine(alphaOp,t,diffuse).a);
  }
  if(textured1 && colorOp1.x!=1){
    vec4 t1=texture(image1,tex1);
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
  private constants = [new Float32Array(4 * 256), new Float32Array(4 * 32)];
  private dirtyShaders = false;
  private dirtyConstants = false;
  private raster?: Uint32Array;
  private fallback: WebGLTexture;
  constructor() {
    const gl = this.surface.getContext('webgl2', {
      alpha: false,
      antialias: false,
      preserveDrawingBuffer: true,
    });
    if (!gl) throw Error('WebGL2 is required for Direct3D.');
    this.gl = gl;
    this.samplers = [gl.createSampler()!, gl.createSampler()!];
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
      [gl.VERTEX_SHADER, vertex(this.shaders[0])],
      [gl.FRAGMENT_SHADER, fragment(this.shaders[1])],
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
    gl.uniform1i(gl.getUniformLocation(program, 'image'), 0);
    gl.uniform1i(gl.getUniformLocation(program, 'image1'), 1);
    return program;
  }
  private selectProgram() {
    const key = this.shaders.join('\0');
    const gl = this.gl;
    let program = this.programs.get(key);
    if (!program) {
      program = this.link();
      if (this.programs.size >= 32) {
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
  private draw(data: Uint32Array, i: number) {
    const gl = this.gl,
      u = this.u;
    if (this.dirtyShaders) this.selectProgram();
    if (this.dirtyConstants) {
      if (this.shaders[0]) gl.uniform4fv(u('vc[0]'), this.constants[0]);
      if (this.shaders[1]) gl.uniform4fv(u('pc[0]'), this.constants[1]);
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
      depth,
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
    gl.viewport(x | 0, (surfaceH - y - h) | 0, w, h);
    const state = this.raster;
    gl.uniform1f(u('pointSize'), state ? new Float32Array(state.buffer, state.byteOffset + 12, 1)[0] : 1);
    const params = state && fog ? new Float32Array(state.buffer, state.byteOffset + 36, 2) : null;
    gl.uniform2f(u('fogParams'), params?.[0] ?? 0, params?.[1] ?? 0);
    if (state?.[4]) {
      gl.enable(gl.SCISSOR_TEST);
      gl.scissor(state[5] | 0, state[6] | 0, state[7], state[8]);
    } else gl.disable(gl.SCISSOR_TEST);
    gl.depthRange(floats[8], floats[9]);
    if (depth) {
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
    const tex = this.textures.get(handle);
    if (handle && !tex) throw Error('Missing Direct3D texture ' + handle.toString(16));
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, tex ?? this.fallback);
    // Per-unit sampler state also works when two stages use one texture.
    const wrap = (mode: number) =>
      mode === 3 ? gl.CLAMP_TO_EDGE : mode === 2 ? gl.MIRRORED_REPEAT : gl.REPEAT;
    for (let unit = 0; unit < 2; unit++) {
      const sampler = this.samplers[unit];
      const state = (index: number) => (d[index] >>> (unit * 16)) & 0xffff;
      const min = (state(33) & 255) === 2;
      const mip = state(33) >>> 8;
      let filter: number = min ? gl.LINEAR : gl.NEAREST;
      if (mip === 1) filter = min ? gl.LINEAR_MIPMAP_NEAREST : gl.NEAREST_MIPMAP_NEAREST;
      if (mip === 2) filter = min ? gl.LINEAR_MIPMAP_LINEAR : gl.NEAREST_MIPMAP_LINEAR;
      gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_S, wrap(state(30)));
      gl.samplerParameteri(sampler, gl.TEXTURE_WRAP_T, wrap(state(31)));
      gl.samplerParameteri(sampler, gl.TEXTURE_MAG_FILTER, state(32) === 2 ? gl.LINEAR : gl.NEAREST);
      gl.samplerParameteri(sampler, gl.TEXTURE_MIN_FILTER, filter);
    }
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, (handle1 && this.textures.get(handle1)) || this.fallback);
    gl.activeTexture(gl.TEXTURE0);
    gl.bufferData(gl.ARRAY_BUFFER, data.subarray(i + 41, i + 41 + 9 * count), gl.STREAM_DRAW);
    gl.drawArrays(
      [0, gl.POINTS, gl.LINES, gl.LINE_STRIP, gl.TRIANGLES, gl.TRIANGLE_STRIP, gl.TRIANGLE_FAN][type],
      0,
      count,
    );
  }
  submit(data: Uint32Array, onPresent: (source: HTMLCanvasElement) => void) {
    const gl = this.gl;
    let i = 0;
    while (i < data.length) {
      const op = data[i++];
      if (op === 1) {
        this.multisample(0);
        this.raster = undefined;
        gl.disable(gl.SCISSOR_TEST);
        gl.disable(gl.CULL_FACE);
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
        gl.scissor(x, (this.targetSize?.[1] ?? this.surface.height) - y - h, w, h);
        gl.clearColor(...color(bg));
        gl.clearDepth(z);
        gl.depthMask(true);
        gl.clear((mask & 1 ? gl.COLOR_BUFFER_BIT : 0) | (mask & 2 ? gl.DEPTH_BUFFER_BIT : 0));
        gl.disable(gl.SCISSOR_TEST);
      } else if (op === 3) {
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
        this.raster = data.slice(i, i + 13);
        const [mask, face, winding] = this.raster;
        i += 13;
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
      } else if (op === 7) {
        this.draw(data, i - 1);
        i += 40 + data[i + 1] * 9;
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
        this.shaders[stage] = new TextDecoder().decode(new Uint8Array(data.buffer, data.byteOffset + i * 4, length));
        i += Math.ceil(length / 4);
        this.dirtyShaders = true;
      } else if (op === 11) {
        const stage = data[i++], first = data[i++] * 4, length = data[i++] * 4;
        this.constants[stage].set(new Float32Array(data.buffer, data.byteOffset + i * 4, length), first);
        i += length;
        this.dirtyConstants = true;
      } else if (op === 12) {
        this.shaders.fill('');
        for (const bank of this.constants) bank.fill(0);
        this.dirtyShaders = true;
      } else throw Error('Unknown Direct3D command ' + op);
    }
  }
}
