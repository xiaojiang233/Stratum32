// Build small, deterministic PE32 programs in memory. Exercise the web UI,
// guest IAT, stdcall COM thunks and actual browser APIs without a cross SDK.
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bytes, data, mem, store, program } from './pe-fixture.mjs';
import { chromium } from 'playwright-core';
import { preview } from 'vite';

// A Windows program using the opengl32 and GDI imports. The first row of the
// 1x2 RGB texture is green, followed by one padding byte, then red.
function glQuad() {
  return program({
    kernel32: ['Sleep','ExitProcess'], user32:['GetDC'],
    gdi32: ['ChoosePixelFormat','SetPixelFormat','SwapBuffers'],
    opengl32:['wglCreateContext','wglMakeCurrent','glEnable','glTexImage2D',
      'glBegin','glTexCoord2f','glVertex2f','glEnd','glGetError','glReadPixels','glNewList','glEndList','glCallList'],
  }, ({call,buf,emit})=>{
    const dc=data+48, pixel=data+64;
    buf.set([40,0,1,0,37,0,0,0,0,24]);
    buf.set([0,255,0,0x55,255,0,0],64);
    call('GetDC',0);
    emit(...store(dc));
    call('ChoosePixelFormat',mem(dc),data);
    call('SetPixelFormat',mem(dc),[0x50],data);
    call('wglCreateContext',mem(dc));
    call('wglMakeCurrent',mem(dc),[0x50]);
    call('glNewList', 1, 0x1300);
    call('glEnable',0xde1);
    call('glTexImage2D',0xde1,0,3,1,2,0,0x1907,0x1401,pixel);
    call('glBegin',7);
    const one=0x3f800000, neg=0xbf800000;
    for(const [u,v] of [[0,0],[1,0],[1,1],[0,1]]) {
      call('glTexCoord2f',u?one:0,v?one:0);
      call('glVertex2f',u?one:neg,v?one:neg);
    }
    call('glEnd');
    call('glEndList');
    emit(0xc7, 0x05, ...bytes(pixel), ...bytes(0)); // overwrite original green texel
    call('glCallList', 1);
    call('glReadPixels', 2, 2, 1, 1, 0x1908, 0x1401, data+96);
    call('SwapBuffers',mem(dc));
    call('Sleep',900);
    call('glGetError');
    // Require a nonzero green channel before SwapBuffers and no GL errors.
    emit(0x80, 0x3d, ...bytes(data+97), 0x60, 0x73, 0x05, 0xb8, ...bytes(1));
    call('ExitProcess',[0x50]);
  });
}

function litStencil() {
  return program({
    kernel32:['Sleep','ExitProcess'],user32:['GetDC'],
    gdi32:['SetPixelFormat','SwapBuffers'],
    opengl32:['wglCreateContext','wglMakeCurrent','glEnable','glClear','glLightfv',
      'glStencilFunc','glStencilOp','glBegin','glVertex2f','glEnd','glGetError'],
  },({call,buf,emit})=>{
    const dc=data+48, one=0x3f800000, neg=0xbf800000;
    buf.set([40,0,1,0,37,0,0,0,0,24]);
    buf.writeUInt32LE(one,68);
    buf.writeUInt32LE(one,76);
    call('GetDC',0);
    emit(...store(dc));
    call('SetPixelFormat',mem(dc),1,data);
    call('wglCreateContext',mem(dc));
    call('wglMakeCurrent',mem(dc),[0x50]);
    call('glClear',0x4400);
    call('glEnable',0xb90);
    call('glStencilFunc',0x207,1,255);
    call('glStencilOp',0x1e00,0x1e00,0x1e01);
    const rect=right=>{
      call('glBegin',7);
      for (const [x,y] of [[neg,neg],[right,neg],[right,one],[neg,one]]) call('glVertex2f',x,y);
      call('glEnd');
    };
    rect(0);
    call('glStencilFunc',0x202,1,255);
    call('glLightfv',0x4000,0x1201,data+64);
    call('glEnable',0x4000);
    call('glEnable',0xb50);
    rect(one);
    call('SwapBuffers',mem(dc));
    call('Sleep',900);
    call('glGetError');
    call('ExitProcess',[0x50]);
  });
}

function triangle(ex = false, declared = false) {
  const create = ex ? 'Direct3DCreate9Ex' : 'Direct3DCreate9';
  return program({ kernel32: ['Sleep', 'ExitProcess'], d3d9: [create] },
    ({ emit, call, method, buf }) => {
      const root = data + 64, dev = data + 68;
      for (const [offset, value] of [[0, 320], [4, 240], [24, 1], [32, 1]]) buf.writeUInt32LE(value, offset);
      [[20,20], [280,20], [20,210]].forEach(([x,y], i) => {
        const v = declared ? 88 + i * 24 : 80 + i * 20;
        buf.writeFloatLE(x, v);
        buf.writeFloatLE(y, v + 4);
        buf.writeFloatLE(1, v + 12);
        buf.writeUInt32LE(0xffff0000, declared ? v - 8 : v + 16);
      });
      if (ex) {
        buf.writeUInt32LE(4, 16);
        call(create, 32, root);
        method(root, 20, 0, 1, 0, 32, data, 0, dev);
      } else {
        call(create, 32);
        emit(...store(root));
        method(root, 16, 0, 1, 0, 32, data, dev);
      }
      method(dev, 43, 0, 0, 1, 0xff002244, 0, 0);
      method(dev, 41);
      if (declared) {
        buf.set([0,0,0,0,4,0,10,0, 0,0,8,0,3,0,9,0, 255,0,0,0,17,0,0,0],160);
        method(dev,86,data+160,data+184);
        method(dev,87,mem(data+184));
      } else method(dev, 89, 0x44);
      method(dev, 83, 4, 1, data + 80, declared ? 24 : 20);
      method(dev, 42);
      if (ex) method(dev, 121, 0, 0, 0, 0, 0);
      else method(dev, 17, 0, 0, 0, 0);
      call('Sleep', 1000);
      call('ExitProcess', 0);
    });
}

// Opposite windings overlap. Additive blending makes a leaked back face yellow.
function culling() {
  return program({kernel32: ['Sleep','ExitProcess'], d3d9: ['Direct3DCreate9']},
    ({emit, call, method, buf}) => {
      const root = data + 64, dev = data + 68;
      [320,240,0,1,0,0,1,0,1].forEach((v,i) => buf.writeUInt32LE(v,i*4));
      call('Direct3DCreate9',32);
      emit(...store(root));
      method(root,16,0,1,0,32,data,dev);
      method(dev,43,0,0,1,0xff000000,0,0);
      method(dev,41);
      method(dev,89,0x44);
      for (const [key,value] of [[27,1],[19,2],[20,2]]) method(dev,57,key,value);
      for (let col=0; col<3; ++col) {
        // Start with the device default (CCW), then switch to CW and NONE.
        if (col) method(dev,57,22,3-col);
        const start = 80 + col*120;
        const corners = [[10,10],[100,10],[10,200]];
        [0,1,2,0,2,1].forEach((corner,i) => {
          const [x,y] = corners[corner], v = start + 20*i;
          buf.writeFloatLE(x+100*col,v);
          buf.writeFloatLE(y,v+4);
          buf.writeFloatLE(1,v+12);
          buf.writeUInt32LE(i<3 ? 0xffff0000 : 0xff00ff00,v+16);
        });
        method(dev,83,4,2,data+start,20);
      }
      method(dev,42);
      method(dev,17,0,0,0,0);
      call('Sleep',1000);
      call('ExitProcess',0);
    });
}

// Level zero is black. Large UV gradients must sample the green 1x1 level.
function mipTexture() {
  return program({kernel32:['Sleep','ExitProcess'],d3d9:['Direct3DCreate9']},({call,method,buf,emit})=>{
    const root=data+64,dev=data+68,tex=data+72,lock=data+76;
    [320,240,0,1,0,0,1,0,1].forEach((v,i)=>buf.writeUInt32LE(v,i*4));
    [[20,20,0,0],[280,20,1024,0],[20,210,0,1024]].forEach(([x,y,u,v],i)=>{
      const off=96+24*i;
      [x,y,0,1,u,v].forEach((f,k)=>buf.writeFloatLE(f,off+4*k));
    });
    call('Direct3DCreate9',32);
    emit(...store(root));
    method(root,16,0,1,0,32,data,dev);
    method(dev,23,2,2,0,0,21,1,tex,0);
    method(tex,19,1,lock,0,0);
    emit(0xa1,...bytes(lock+4),0xc7,0,...bytes(0xff00ff00));
    method(tex,20,1);
    method(dev,65,0,mem(tex));
    method(dev,69,0,7,1);
    method(dev,43,0,0,1,0xff000000,0,0);
    method(dev,41);
    method(dev,89,0x104);
    method(dev,83,4,1,data+96,24);
    method(dev,42);
    method(dev,17,0,0,0,0);
    call('Sleep',1000);
    call('ExitProcess',0);
  });
}

// VS 2.0 adds a clip-space offset to FVF positions. PS 2.0 writes a
// guest constant through a swizzle, independently of the red vertex color.
function shaders() {
  return program({kernel32: ['Sleep','ExitProcess'], d3d9: ['Direct3DCreate9']},
    ({emit,call,method,buf}) => {
      const root=data+64, dev=data+68, vs=data+72, ps=data+76;
      const words=(off,values)=>values.forEach((v,i)=>buf.writeUInt32LE(v,off+4*i));
      words(0,[320,240,0,1,0,0,1,0,1]);
      [[-1,-1], [-1,1], [0,-1]].forEach(([x,y],i)=>{
        buf.writeFloatLE(x,80+16*i);
        buf.writeFloatLE(y,84+16*i);
        buf.writeUInt32LE(0xffff0000,92+16*i);
      });
      words(144,[0xfffe0200, 0x0200001f,0x80000000,0x900f0000,
        0x03000002,0xc00f0000,0x90e40000,0xa0e40000,0xffff]);
      words(192,[0xffff0200, 0x02000001,0x800f0800,0xa0e10000,0xffff]);
      words(224,[0x3f800000,0,0,0]);
      words(240,[0x3f800000,0,0,0x3f800000]);
      call('Direct3DCreate9',32);
      emit(...store(root));
      method(root,16,0,1,0,32,data,dev);
      method(dev,91,data+144,vs);
      method(dev,106,data+192,ps);
      method(dev,92,mem(vs));
      method(dev,107,mem(ps));
      method(dev,94,0,data+224,1);
      method(dev,109,0,data+240,1);
      method(dev,43,0,0,1,0xff000000,0,0);
      method(dev,41);
      method(dev,89,0x42);
      method(dev,83,4,1,data+80,16);
      method(dev,42);
      method(dev,17,0,0,0,0);
      call('Sleep',1200);
      call('ExitProcess',0);
    });
}

// The first draw uses a VS 3.0 relative constant and a COLOR0 varying with
// different register numbers in the two stages. Only IF + two REP iterations
// can turn the red vertices yellow using c223. SM1 uses implicit lengths.
function shaderPipeline(profile) {
  const legacy = profile === 'sm1' || profile === 'pair';
  return program({kernel32: ['Sleep','ExitProcess'], d3d9: ['Direct3DCreate9']},
    ({emit,call,method,buf}) => {
      const root=data+64, dev=data+68, vs=data+72, ps=data+76;
      const words=(off,values)=>values.forEach((v,i)=>buf.writeUInt32LE(v,off+4*i));
      words(0,[320,240,0,1,0,0,1,0,1]);
      [[-1,-1], [-1,1], [0,-1]].forEach(([x,y],i)=>{
        buf.writeFloatLE(x,80+16*i);
        buf.writeFloatLE(y,84+16*i);
        buf.writeUInt32LE(0xffff0000,92+16*i);
      });
      words(128,legacy ? [
        0xfffe0101, 2,0xc00f0000,0x90e40000,0xa0e40000,
        1,0xd00f0000,0x90e40001,0xffff,
      ] : [
        0xfffe0300,
        0x0200001f,0x80000000,0x900f0000,
        0x0200001f,0x8000000a,0x900f0001,
        0x0200001f,0x80000000,0xe00f0000,
        0x0200001f,0x8000000a,0xe00f0001,
        0x0200002e,0xb0010000,0xa0000000, // mova a0.x,c0.x
        0x04000002,0xe00f0000,0x90e40000,0xa0e42000,0xb0000000,
        0x02000001,0xe00f0001,0x90e40001,0xffff,
      ]);
      words(240,profile === 'pair' ? [
        0xffff0103,1,0x800f0000,0x90e40000, // r0 is red
        1,0x80070000,0x90c60000, // mov r0.rgb,v0.bgra
        0x40000001,0x80080000,0x80000000, // +mov r0.a,r0.r
        1,0x80070000,0x80ff0000,0xffff, // r0.rgb gets old red from alpha
      ] : profile === 'flow' ? [
        0xffff0300,
        0x02000001,0x800f0000,0xa0e40000, // mov r0,c0
        0x01000019,0xa0e41000, // call l0
        0x02000001,0x800f0800,0x80e40000,28,
        0x0100001e,0xa0e41000,
        0x0301005e,0xb00f1000,0xa05500df,0xa00000df, // setp_gt p0,c223.y,c223.x
        0x0200001b,0xf0e40800,0xf0e4000f, // loop aL,i15
        0x14000002,0x800f0000,0xb0001000,0x80e40000,0xa0e400df,
        29,28,0xffff,
      ] : legacy ? [
        0xffff0104,1,0x800f0000,0x90c60000,0xffff, // mov r0,v0.zyxw
      ] : [
        0xffff0300,
        0x0200001f,0x8000000a,0x900f0002,
        0x02000001,0x800f001f,0x90e40002,
        0x01000028,0xe0e4080f, // if b15
        0x01000026,0xf0e4000f, // rep i15
        0x03000002,0x800f001f,0x80e4001f,0xa0e400df,
        39,42,
        0x02000001,0x800f001f,0xa0e40000,
        43,0x02000001,0x800f0800,0x80e4001f,0xffff,
      ]);
      words(384,[0x3f800000,0,0,0,0x3f800000,0,0,0,0,0x3f000000,0,0,2,0,0,0,1]);
      call('Direct3DCreate9',32);
      emit(...store(root));
      method(root,16,0,1,0,32,data,dev);
      method(dev,91,data+128,vs);
      method(dev,106,data+240,ps);
      method(dev,92,mem(vs));
      method(dev,107,mem(ps));
      method(dev,94,0,data+384,2);
      method(dev,109,223,data+416,1);
      method(dev,111,15,data+432,1);
      method(dev,113,15,data+448,1);
      method(dev,43,0,0,1,0xff000000,0,0);
      method(dev,41);
      method(dev,89,0x42);
      method(dev,83,4,1,data+80,16);
      method(dev,42);
      method(dev,17,0,0,0,0);
      call('Sleep',1200);
      call('ExitProcess',0);
    });
}

// First pass writes green to the backbuffer and a vertical gradient to RT1.
// The second pass reads the latter through s15 into the right half only.
function shaderTargets() {
  return program({kernel32:['Sleep','ExitProcess'],d3d9:['Direct3DCreate9']},({call,method,emit,buf})=>{
    const root=data+48,dev=data+52,tex=data+56,surf=data+60,ps=data+64,read=data+68;
    const words=(off,list)=>list.forEach((v,i)=>buf.writeUInt32LE(v,off+4*i));
    words(0,[320,240,0,1,0,0,1,0,1]);
    const one=0x3f800000;
    for (let i=0;i<4;++i) {
      buf.writeFloatLE((i&1)*320-0.5,80+i*24);
      buf.writeFloatLE((i>>1)*240-0.5,84+i*24);
      words(88+i*24,[0,one,0x3f000000,(i>>1)*one]);
    }
    words(176,[0xffff0300,0x0200001f,0x80000005,0x900f0001,
      0x05000051,0xa00f0000,0,0,one,one,
      0x02000001,0x800f0800,0xa0d80000,
      0x02000001,0x800f0801,0xa0e40000,
      0x02000001,0x80010801,0x90550001,0xffff]);
    words(272,[0xffff0300,0x0200001f,0x80000005,0x900f0001,
      0x0200001f,0x90000000,0xa00f080f,
      0x0300005f,0x800f0000,0x90e40001,0xa0e4080f,
      0x02000001,0x800f0800,0x80e40000,0xffff]);
    call('Direct3DCreate9',32);
    emit(...store(root));
    method(root,16,0,1,0,32,data,dev);
    method(dev,23,320,240,1,1,21,0,tex,0);
    method(tex,18,0,surf);
    method(dev,106,data+176,ps);
    method(dev,106,data+272,read);
    method(dev,89,0x104);
    method(dev,41);
    method(dev,37,1,mem(surf));
    method(dev,107,mem(ps));
    method(dev,83,5,2,data+80,24);
    method(dev,37,1,0);
    method(dev,65,15,mem(tex));
    method(dev,107,mem(read));
    for(const i of [0,2])emit(0xc7,0x05,...bytes(data+80+i*24),...bytes(0x431f8000));
    method(dev,83,5,2,data+80,24);
    method(dev,42);
    method(dev,17,0,0,0,0);
    call('Sleep',1000);
    call('ExitProcess',0);
  });
}

// Only +Z of the cube and slice one of the volume have the expected color.
// Use the final vertex sampler for the third variant.
function layeredTexture(cube, vertex = false, matrix = false) {
  return program({kernel32:['Sleep','ExitProcess'],d3d9:['Direct3DCreate9']},({call,method,emit,buf})=>{
    const root=data+64,dev=data+68,tex=data+72,lock=data+76,shader=data+88;
    const words=(off,list)=>list.forEach((v,i)=>buf.writeUInt32LE(v,off+4*i));
    words(0,[320,240,0,1,0,0,1,0,1]);
    const one=0x3f800000;
    for (let i=0;i<4;++i) {
      buf.writeFloatLE(vertex || matrix ? 2*(i&1)-1 : (i&1)*320-0.5,96+i*16);
      buf.writeFloatLE(vertex || matrix ? 1-2*(i>>1) : (i>>1)*240-0.5,100+i*16);
      words(104+i*16,[0,one]);
    }
    const dcl=[0x0200001f,cube ? 0x98000000 : 0xa0000000,0xa00f0803,
      0x05000051,0xa00f0000,0,0,cube ? one : 0x3f400000,0];
    if (matrix) words(272,[
      0xfffe0101,81,0xa00f0000,0,0,one,0,81,0xa00f0001,0,0,0,0,
      1,0xc00f0000,0x90e40000,1,0xe00f0000,0xa0e40000,1,0xe00f0001,0xa0e40001,
      1,0xe00f0002,0xa0e40001,1,0xe00f0003,0xa0e40000,0xffff,
    ]);
    words(176,matrix ? [
      0xffff0103,64,0xb00f0000,
      73,0xb00f0001,0xb0e40000,73,0xb00f0002,0xb0e40000,
      74,0xb00f0003,0xb0e40000,1,0x800f0000,0xb0e40003,0xffff,
    ] : vertex ? [
      0xfffe0300,0x0200001f,0x80000000,0x900f0000,
      0x0200001f,0x80000000,0xe00f0000,0x0200001f,0x8000000a,0xe00f0001,
      ...dcl,0x02000001,0xe00f0000,0x90e40000,
      0x0300005f,0x800f0000,0xa0e40000,0xa0e40803,
      0x02000001,0xe00f0001,0x80e40000,0xffff,
    ] : [
      0xffff0300,...dcl,
      0x0200005b,0x800f0001,0xa0e40000, // dsx
      0x0200005c,0x800f0002,0xa0e40000, // dsy
      0x0500005d,0x800f0000,0xa0e40000,0xa0e40803,0x80e40001,0x80e40002,
      0x02000001,0x800f0800,0x80e40000,0xffff,
    ]);
    call('Direct3DCreate9',32);
    emit(...store(root));
    method(root,16,0,1,0,32,data,dev);
    if (cube) {
      method(dev,25,1,1,0,21,1,tex,0);
      method(tex,19,4,0,lock,0,0);
      emit(0xa1,...bytes(lock+4),0xc7,0,...bytes(0xff0000ff));
      method(tex,20,4,0);
    } else {
      method(dev,24,1,1,2,1,0,21,1,tex,0);
      method(tex,19,0,lock,0,0);
      emit(0xa1,...bytes(lock+8),0xc7,0,...bytes(0xffff0000),0xc7,0x40,4,...bytes(0xff00ff00));
      method(tex,20,0);
    }
    if (matrix) {
      method(dev,91,data+272,shader);
      method(dev,92,mem(shader));
    }
    method(dev,vertex ? 91 : 106,data+176,shader);
    method(dev,vertex ? 92 : 107,mem(shader));
    method(dev,65,vertex ? 260 : 3,mem(tex));
    method(dev,89,vertex || matrix ? 2 : 4);
    method(dev,41);
    method(dev,83,5,2,data+96,16);
    method(dev,42);
    method(dev,17,0,0,0,0);
    call('Sleep',800);
    call('ExitProcess',0);
  });
}

function readRenderTarget() {
  return program({kernel32:['ExitProcess'],d3d9:['Direct3DCreate9']},({call,method,emit,buf})=>{
    const root=data+64,dev=data+68,src=data+72,dst=data+76,lock=data+80;
    [320,240,22,1,0,0,1,0,1].forEach((v,i)=>buf.writeUInt32LE(v,4*i));
    call('Direct3DCreate9',32);
    emit(...store(root));
    method(root,16,0,1,0,32,data,dev);
    method(dev,18,0,0,0,src);
    method(dev,36,320,240,22,2,dst,0);
    method(dev,43,0,0,1,0xff123456,0,0);
    method(dev,32,mem(src),mem(dst));
    method(dst,13,lock,0,16);
    // Return zero only when the first X8R8G8B8 pixel matches the clear.
    emit(0xa1,...bytes(lock+4),0x8b,0x00,0x35,...bytes(0xff123456));
    call('ExitProcess',[0x50]);
  });
}

function midiOutput() {
  return program({
    kernel32: ['Sleep', 'ExitProcess'],
    winmm: ['midiOutOpen', 'midiOutShortMsg', 'midiOutClose'],
  }, ({call}) => {
    call('midiOutOpen', data, -1, 0, 0, 0);
    call('midiOutShortMsg', mem(data), 0x604590); // isolated A4 test tone
    call('Sleep', 650);
    call('midiOutShortMsg', mem(data), 0x004580);
    call('Sleep', 450);
    call('midiOutClose', mem(data));
    call('ExitProcess', 0);
  });
}

function uploader() {
  return program({
    kernel32: ['ExitProcess','GetLastError'],
    wininet: ['InternetOpenA','InternetConnectA','HttpOpenRequestA','HttpSendRequestA','InternetReadFile'],
  }, ({call,emit,buf}) => {
    const h=data+128;
    buf.write('upload.example.org',0);
    buf.write('POST',32);
    buf.write('/save',48);
    buf.write('Content-Type: text/plain\r\n',64);
    buf.set([0xff,0,1],112);
    call('InternetOpenA',0,1,0,0,0);
    emit(...store(h));
    call('InternetConnectA',mem(h),data,8443,0,0,3,0,0);
    emit(...store(h));
    call('HttpOpenRequestA',mem(h),data+32,data+48,0,0,0,0x800000,0);
    emit(...store(h));
    call('HttpSendRequestA',mem(h),data+64,-1,data+112,3);
    emit(0x85,0xc0,0x75,13);
    call('GetLastError');
    call('ExitProcess',[0x50]);
    call('InternetReadFile',mem(h),h+12,1,h+8);
    call('ExitProcess',mem(h+12));
  });
}

function memoryProbe(mib) {
  return program({kernel32:['VirtualAlloc','GlobalMemoryStatusEx','ExitProcess']}, ({call,emit,buf})=>{
    const size = (mib === 1024 ? 384 : 192) * 1048576;
    buf.writeUInt32LE(64,0);
    call('GlobalMemoryStatusEx',data);
    call('VirtualAlloc',0,size,0x3000,4);
    emit(0x85,0xc0,0x75,11);
    call('ExitProcess',1);
    emit(0xc7,0x80,...bytes(size-4),...bytes(0x12345678));
    emit(0x81,0xb8,...bytes(size-4),...bytes(0x12345678),0x74,11);
    call('ExitProcess',2);
    emit(0xa1,...bytes(data+8),0xc1,0xe8,20);
    call('ExitProcess',[0x50]);
  });
}

function argsProbe() {
  return program({kernel32:['GetCommandLineA','lstrlenA','ExitProcess']}, ({call}) => {
    call('GetCommandLineA');
    call('lstrlenA',[0x50]);
    call('ExitProcess',[0x50]);
  });
}

const liveURL = 'https://registry.npmjs.org/is-number/latest';
function downloader(url = liveURL) {
  return program({
    kernel32: ['GetStdHandle','WriteFile','GetLastError','ExitProcess'],
    wininet: ['InternetOpenA','InternetOpenUrlA','InternetReadFile','InternetCloseHandle'],
  }, ({ call, emit, buf }) => {
    const session = data + 80, response = data + 84, out = data + 88;
    const count = data + 92, written = data + 96, chunk = data + 128;
    assert(Buffer.byteLength(url) < 80);
    buf.write(url, 'ascii');
    call('GetStdHandle', -11);
    emit(...store(out));
    call('InternetOpenA', 0, 1, 0, 0, 0);
    emit(...store(session));
    call('InternetOpenUrlA', mem(session), data, 0, 0, 0, 0);
    emit(0x85,0xc0,0x75,13); // if successful skip the error exit
    call('GetLastError');
    call('ExitProcess',[0x50]);
    emit(...store(response));
    // Read 257-byte chunks until EOF. Echo guest bytes over the emulated
    // standard handle so the test can compare them with the HTTP response.
    call('InternetReadFile',mem(response),chunk,257,count);
    emit(0x83,0x3d,...bytes(count),0,0x74,35);
    call('WriteFile',mem(out),chunk,mem(count),written,0);
    emit(0xeb, -71);
    call('InternetCloseHandle',mem(response));
    call('InternetCloseHandle',mem(session));
    call('ExitProcess',0);
  });
}

const server = await preview({ preview: { host: '127.0.0.1', port: 0 } });
let browser;
try {
  browser = await chromium.launch({
    channel: process.env.BROWSER_CHANNEL || 'chrome', headless: true,
    args: ['--enable-unsafe-swiftshader'],
    proxy: process.env.STRATUM_TEST_PROXY
      ? { server: process.env.STRATUM_TEST_PROXY, bypass: '127.0.0.1,localhost' } : undefined,
  });
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  // Give the guest time to report its own 15s HTTP timeout and LastError.
  page.setDefaultTimeout(25000);
  const wait = async status => {
    await page.waitForFunction(label => {
      const actual = document.querySelector('#status').textContent;
      return actual === label || actual === 'Fault' || actual.startsWith('Exited');
    }, status)
      .catch(async e => { throw Error(e.message + '\n' + await page.textContent('#log')); });
    assert.equal(await page.textContent('#status'), status, await page.textContent('#log'));
  };
  async function load(name, buffer) {
    await page.setInputFiles('#picker', { name, mimeType: 'application/octet-stream', buffer });
    await page.waitForFunction(n => document.querySelector('#filename').textContent === n, name);
    await wait('Ready');
  }
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello&jit=1');
  await wait('Ready');
  await load('opengl.exe', glQuad());
  await page.click('#run');
  await wait('Sleeping');
  assert.equal(await page.textContent('#display-tag'),'WebGL2');
  const quad = await page.locator('canvas').evaluate(c=>{
    const pixel = y => [...c.getContext('2d').getImageData(c.width/2,y,1,1).data];
    return [pixel(c.height/4),pixel(3*c.height/4)];
  });
  assert.ok(quad[0][0]>245 && quad[0][1]<10 && quad[1][0]<10 && quad[1][1]>245,JSON.stringify(quad));
  await wait('Exited (0)');
  console.log('WGL, display list with a textured OpenGL quad and synchronous glReadPixels before swap passed.');
  await load('light.exe', litStencil());
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c=>{
    const pixel = x => [...c.getContext('2d').getImageData(x,c.height/2,1,1).data];
    return [pixel(c.width/4),pixel(3*c.width/4)];
  }), [[10,214,10,255],[0,0,0,255]]);
  await wait('Exited (0)');
  console.log('OpenGL directional lighting clipped to guest stencil passed.');
  await load('triangle.exe', triangle());
  await page.click('#run');
  await wait('Sleeping');
  assert.equal(await page.textContent('#display-tag'), 'WebGL2');
  assert.deepEqual(await page.locator('canvas').evaluate(c => {
    const pixel = (x, y) => [...c.getContext('2d').getImageData(x, y, 1, 1).data];
    return [c.width, c.height, pixel(50, 50), pixel(300, 200)];
  }), [320, 240, [255,0,0,255], [0,34,68,255]]);
  await wait('Exited (0)');
  console.log('D3D9 PE32 triangle and background pixels passed in WebGL2.');
  await load('culling.exe', culling());
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c =>
    [30,130,230].map(x => [...c.getContext('2d').getImageData(x,40,1,1).data])),
    [[255,0,0,255],[0,255,0,255],[255,255,0,255]]);
  await wait('Exited (0)');
  console.log('D3D9 CCW, CW and disabled culling with additive blending passed.');
  await load('declaration.exe', triangle(false,true));
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c =>
    [...c.getContext('2d').getImageData(50,50,1,1).data]),[255,0,0,255]);
  await wait('Exited (0)');
  console.log('D3D9 declaration with color first, padding and POSITIONT passed.');
  await load('msaa.exe', triangle(true));
  await page.click('#run');
  await wait('Sleeping');
  const edges = await page.locator('canvas').evaluate(c => {
    const {data} = c.getContext('2d').getImageData(0,0,c.width,c.height);
    let mixed = 0;
    for (let i = 0; i < data.length; i += 4) if (data[i] > 0 && data[i] < 255) mixed++;
    return mixed;
  });
  assert.ok(edges > 100 && edges < 2000, 'unexpected MSAA edge count ' + edges);
  await wait('Exited (0)');
  console.log('D3D9Ex 4x MSAA triangle resolved with', edges, 'partially covered pixels.');
  await load('mip.exe',mipTexture());
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c =>
    [...c.getContext('2d').getImageData(50,50,1,1).data]),[0,255,0,255]);
  await wait('Exited (0)');
  console.log('D3D9 minified texture selected the guest-written green mip in WebGL2.');
  await load('shader.exe', shaders());
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c => {
    const pixel = x => [...c.getContext('2d').getImageData(x, 180, 1, 1).data];
    return [pixel(40),pixel(200)];
  }), [[0,0,0,255],[0,255,0,255]]);
  await wait('Exited (0)');
  console.log('Guest VS 2.0 position and PS 2.0 color passed in WebGL2.');
  for (const [profile, expected, title] of [
    ['sm3', [255,255,0,255], 'SM3 relative address, varying, IF, REP, i15/b15 and c223'],
    ['sm1', [0,0,255,255], 'VS 1.1 + PS 1.4'],
    ['pair', [255,255,255,255], 'PS 1.3 co-issued color/alpha reads'],
    ['flow', [0,255,0,255], 'SM3 CALL, LOOP, SETP and predicated ADD'],
  ]) {
    await load(profile + '.exe',shaderPipeline(profile));
    await page.click('#run');
    await wait('Sleeping');
    assert.deepEqual(await page.locator('canvas').evaluate(c => {
      const pixel = x => [...c.getContext('2d').getImageData(x,180,1,1).data];
      return [pixel(40),pixel(200)];
    }), [[0,0,0,255],expected]);
    await wait('Exited (0)');
    console.log(title + ' passed.');
  }
  await load('targets.exe',shaderTargets());
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c=>{
    const pixel=(x,y)=>[...c.getContext('2d').getImageData(x,y,1,1).data];
    return [pixel(80,60),pixel(240,60),pixel(240,180)];
  }),[[0,255,0,255],[64,0,255,255],[192,0,255,255]]);
  await wait('Exited (0)');
  console.log('D3D9 MRT oC1 sampled via s15 and TEXLDL passed.');
  for (const [name,cube,vertex] of [['cube',true,false],['volume',false,false],['vertex-cube',true,true],['matrix',true,false]]) {
    await load(name+'.exe',layeredTexture(cube,vertex,name==='matrix'));
    await page.click('#run');
    await wait('Sleeping');
    assert.deepEqual(await page.locator('canvas').evaluate(c =>
      [...c.getContext('2d').getImageData(160,120,1,1).data]),
      cube ? [0,0,255,255] : [0,255,0,255],name);
    await wait('Exited (0)');
    console.log('D3D9 '+name+' '+(vertex ? 'vertex TEXLDL' : name==='matrix' ? 'PS 1.3 TEXM3X3' : 'DSX/DSY and TEXLDD')+' passed.');
  }
  await load('readback.exe', readRenderTarget());
  await page.click('#run');
  await wait('Exited (0)');
  console.log('D3D9 GetRenderTargetData into a locked system-memory surface passed.');
  // Observe the actual samples sent to the Web Audio destination.
  await page.evaluate(() => {
    const connect = AudioNode.prototype.connect;
    AudioNode.prototype.connect = function (target, ...args) {
      if (this instanceof StereoPannerNode && target instanceof AudioDestinationNode) {
        const analyser = this.context.createAnalyser();
        connect.call(this, analyser);
        window.level = () => {
          const samples = new Float32Array(analyser.fftSize);
          analyser.getFloatTimeDomainData(samples);
          return Math.max(...samples.map(Math.abs));
        };
      }
      return connect.call(this, target, ...args);
    };
  });
  await load('midi.exe', midiOutput());
  await page.click('#run');
  await page.waitForFunction(() => window.level?.() > 0.001);
  await page.waitForFunction(() => window.level() < 0.00001 &&
    document.querySelector('#status').textContent === 'Sleeping');
  await wait('Exited (0)');
  console.log('WinMM isolated MIDI note produced nonzero Web Audio samples, then silence.');
  const requests = [];
  page.on('request', req => { if (req.url() === liveURL) requests.push(req); });
  async function allow(site) {
    await page.click('#current');
    await page.fill('#internet-origin',site);
    await page.press('#internet-origin','Enter');
    await page.keyboard.press('Escape');
  }
  await load('offline.exe', downloader());
  await page.click('#run');
  await wait('Exited (12029)');
  await load('denied.exe', downloader());
  await allow('https://example.org');
  await page.click('#run');
  await wait('Exited (5)');
  assert.equal(requests.length, 0);
  console.log('WinINet offline and origin denial passed without requests.');
  // Playwright serves the failure fixtures locally. The optional live GET
  // below uses a different origin and no interception.
  const fixture = 'https://wininet.example.org';
  const seen = [];
  await page.route(fixture + '/**', async route => {
    const path = new URL(route.request().url()).pathname;
    seen.push(path);
    const headers = { 'Access-Control-Allow-Origin': '*' };
    if (path === '/redirect')
      return route.fulfill({ status: 302, headers: { ...headers, Location: fixture + '/unexpected' } });
    if (path === '/large')
      return route.fulfill({ headers, body: Buffer.alloc(8 * 1024 * 1024 + 1) });
    return route.abort();
  });
  for (const [path, error] of [['redirect',12029], ['large',8]]) {
    await load(path + '.exe', downloader(fixture + '/' + path));
    await allow(fixture);
    await page.click('#run');
    await wait('Exited (' + error + ')');
  }
  assert.deepEqual(seen, ['/redirect','/large']);
  await page.unroute(fixture + '/**');
  console.log('WinINet rejected a redirect and an oversized response in local fixtures.');
  const toggleFull = async on => {
    await page.click('#current');
    await page.setChecked('#internet-full',on);
    assert.equal(await page.isVisible('#net-badge'),on);
    assert.equal(await page.isDisabled('#internet-origin'),on);
    await page.keyboard.press('Escape');
  };
  await load('args.exe',argsProbe());
  await toggleFull(true);
  await page.click('#current');
  await page.fill('#launch-args','-game valve -windowed');
  await page.click('#apply-args');
  await wait('Ready');
  assert.equal(await page.isChecked('#internet-full'),false);
  await page.click('#run');
  await wait('Exited (' + '"C:\\args.exe" -game valve -windowed'.length + ')');
  const dst='https://upload.example.org:8443/save';
  const uploads=[];
  await page.route(dst,async route => {
    const req=route.request();
    uploads.push([req.method(),req.postDataBuffer(),req.headers()['content-type']]);
    await route.fulfill({status:201,headers:{'Access-Control-Allow-Origin':'*'},body:'A'});
  });
  await load('upload.exe',uploader());
  assert.equal(await page.inputValue('#launch-args'),'');
  await toggleFull(true);
  await page.click('#run');
  await wait('Exited (65)');
  assert.deepEqual(uploads,[['POST',Buffer.from([255,0,1]),'text/plain']]);
  await load('disable.exe',downloader());
  assert.equal(await page.isChecked('#internet-full'),false);
  await toggleFull(true);
  await toggleFull(false);
  await page.click('#run');
  await wait('Exited (12029)');
  assert.equal(requests.length,0);
  console.log('Launch arguments, full network POST, revoke and reset passed.');
  if (process.argv.includes('--live')) {
    await load('internet.exe', downloader());
    assert.equal(await page.inputValue('#internet-origin'), '');
    await toggleFull(true);
    await page.click('#run');
    await wait('Exited (0)');
    assert.equal(requests.length, 1);
    const received = await requests[0].response();
    assert.ok(received, requests[0].failure()?.errorText);
    assert.equal(received.status(), 200);
    const expected = await received.text();
    assert.equal(JSON.parse(expected).name, 'is-number');
    const headers = await requests[0].allHeaders();
    for (const key of ['referer','authorization','cookie']) assert.equal(headers[key], undefined);
    const output = (await page.locator('#log .stdout span').allTextContents()).join('');
    assert.equal(output, expected);
    await page.click('#reset');
    await wait('Ready');
    assert.equal(await page.inputValue('#internet-origin'), '');
    console.log('Live WinINet GET', received.status(), Buffer.byteLength(expected), 'matching bytes via PE32.');
  }
  // Stress large heaps separately so the default suite works on small hosts.
  if (process.argv.includes('--large-memory')) {
    const dir = mkdtempSync(join(tmpdir(), 'stratum-folder-'));
    try {
      const probe = program({kernel32:['GetFileAttributesExA','ExitProcess']}, ({call,buf}) => {
        buf.write('valve\\pak0.pak\0');
        call('GetFileAttributesExA',data,0,data+64);
        call('ExitProcess',mem(data+64+32));
      });
      mkdirSync(join(dir, 'Valve'));
      writeFileSync(join(dir, 'Valve', 'Pak0.pak'), Buffer.alloc(12345));
      writeFileSync(join(dir, 'folder.exe'), probe);
      await page.evaluate(() => {
        const read = File.prototype.arrayBuffer;
        window.pakReads = 0;
        File.prototype.arrayBuffer = function () {
          if (/\.pak$/i.test(this.name)) window.pakReads++;
          return read.call(this);
        };
      });
      await page.click('#current');
      await page.uncheck('#auto-run');
      await page.keyboard.press('Escape');
      await page.setInputFiles('#folder-picker', dir);
      await page.waitForFunction(() => document.querySelector('#filename').textContent === 'folder.exe');
      await wait('Ready');
      assert.equal(await page.textContent('#memory'), '512 MiB');
      await page.click('#run');
      await wait('Exited (12345)');
      assert.equal(await page.evaluate(() => window.pakReads), 0);
      console.log('Folder Auto 512 MiB, opt-out of auto-run and lazy PE32 file metadata passed.');
    } finally {
      rmSync(dir, {recursive:true, force:true});
    }
    for (const mib of [512,1024]) {
      await load('memory'+mib+'.exe',memoryProbe(mib));
      await page.click('#current');
      await page.selectOption('#memory-mib',String(mib));
      await page.click('#apply-args');
      await page.waitForFunction(n=>document.querySelector('#memory').textContent===n+' MiB',mib);
      await wait('Ready');
      await page.click('#run');
      await wait('Exited (' + mib + ')');
      console.log(mib,'MiB reported by GlobalMemoryStatusEx, guest large allocation and last DWORD passed.');
    }
  }
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  server.httpServer.close();
}
