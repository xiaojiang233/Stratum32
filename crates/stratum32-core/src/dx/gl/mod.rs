//! Desktop OpenGL compatibility path. WGL handles belong to this VM. No guest
//! pointer, GL name, extension string or shader source is a host handle.
mod lighting;
mod lists;
mod matrix;
mod texture;
mod vertex;

use super::d3d::Render;
use crate::{memory::Memory, Machine, Result};
use matrix::{double, Mat, ID};
use std::collections::{BTreeMap, BTreeSet};
use texture::Texture;
use vertex::{scalar, Array, Vertex};

type GlResult<T> = std::result::Result<T, u32>;
const ENUM: u32 = 0x500;
const VALUE: u32 = 0x501;
const OP: u32 = 0x502;
const OOM: u32 = 0x505;
const FLOAT: u32 = 0x1406;
const DOUBLE: u32 = 0x140a;
const TEX: u32 = 0x0de1;
const UNITS: usize = 2;
const MAX_VERTICES: usize = 196608;

#[derive(Default)]
pub(super) struct Wgl {
    formats: BTreeSet<u32>,
    contexts: BTreeMap<u32, Context>,
    current: BTreeMap<u32, (u32, u32)>, // tid -> (HDC, HGLRC)
    serial: u32,
    strings: BTreeMap<u32, u32>,
    drawable: u32,
}

struct Context {
    lists: lists::Lists,
    lighting: lighting::Lighting,
    stencil: [u32; 8],
    offset: [u32; 2],
    flat: bool,
    error: u32,
    size: [u32; 2],
    viewport: [u32; 4],
    scissor: [u32; 4],
    depth: [f32; 2],
    depth_write: bool,
    depth_func: u32,
    blend: [u32; 2],
    alpha: [u32; 2],
    cull: u32,
    winding: u32,
    mask: u32,
    clear: [f32; 4],
    clear_depth: f32,
    point: f32,
    mode: u32,
    mat: [Mat; 4],
    stacks: [Vec<Mat>; 4],
    enabled: BTreeSet<u32>,
    primitive: Option<u32>,
    vertices: Vec<Vertex>,
    current: Vertex,
    arrays: [Array; 5],
    client: usize,
    active: usize,
    bound: [u32; UNITS],
    tex_on: [bool; UNITS],
    env: [u32; UNITS],
    textures: BTreeMap<u32, Texture>,
    next_tex: u32,
    unpack: u32,
    row_length: u32,
    pack: u32,
    pack_row: u32,
    fog: [f32; 4],
    fog_color: [f32; 4],
}
impl Context {
    fn new([w, h]: [u32; 2]) -> Self {
        Self {
            lists: Default::default(),
            lighting: Default::default(),
            stencil: [0x207, 0, 255, 255, 0x1e00, 0x1e00, 0x1e00, 0],
            offset: [0; 2],
            flat: false,
            error: 0,
            size: [w, h],
            viewport: [0, 0, w, h],
            scissor: [0, 0, w, h],
            depth: [0., 1.],
            depth_write: true,
            depth_func: 0x201,
            blend: [2, 1],
            alpha: [0x207, 0],
            cull: 0x405,
            winding: 0x901,
            mask: 15,
            clear: [0.; 4],
            clear_depth: 1.,
            point: 1.,
            mode: 0x1700,
            mat: [ID; 4],
            stacks: Default::default(),
            enabled: BTreeSet::new(),
            primitive: None,
            vertices: vec![],
            current: Vertex::default(),
            arrays: Default::default(),
            client: 0,
            active: 0,
            bound: [0; UNITS],
            tex_on: [false; UNITS],
            env: [0x2100; UNITS],
            textures: BTreeMap::new(),
            next_tex: 1,
            unpack: 4,
            row_length: 0,
            pack: 4,
            pack_row: 0,
            fog: [0x800 as f32, 1., 0., 1.],
            fog_color: [0.; 4],
        }
    }
    fn fail(&mut self, err: u32) {
        if self.error == 0 {
            self.error = err;
        }
    }
}

fn gdi(n: &str) -> Option<u32> {
    Some(match n {
        "ChoosePixelFormat" => 2,
        "SetPixelFormat" => 3,
        "DescribePixelFormat" => 4,
        "GetPixelFormat" | "SwapBuffers" => 1,
        _ => return None,
    })
}
pub(crate) fn argc(dll: &str, n: &str) -> Option<u32> {
    match dll {
        "gdi32.dll" => gdi(n),
        "glu32.dll" => match n {
            "gluPerspective" | "gluOrtho2D" => Some(8),
            "gluLookAt" => Some(18),
            _ => None,
        },
        "opengl32.dll" => Some(match n {
            "wglCreateContext" | "wglDeleteContext" | "wglGetProcAddress" => 1,
            "wglGetCurrentContext" | "wglGetCurrentDC" => 0,
            "wglMakeCurrent" | "wglSwapLayerBuffers" => 2,
            "glEnd" | "glFinish" | "glFlush" | "glGetError" | "glLoadIdentity" | "glPushMatrix"
            | "glPopMatrix" => 0,
            "glEndList" => 0,
            "glClearStencil" | "glStencilMask" => 1,
            "glPolygonOffset" | "glColorMaterial" | "glLightModelf" | "glLightModelfv"
            | "glLightModeli" | "glLightModeliv" => 2,
            "glStencilFunc" | "glStencilOp" | "glLightf" | "glLightfv" | "glLighti"
            | "glLightiv" | "glMaterialf" | "glMaterialfv" | "glMateriali" | "glMaterialiv" => 3,
            "glGenLists" | "glIsList" | "glCallList" | "glListBase" => 1,
            "glDeleteLists" | "glNewList" => 2,
            "glCallLists" => 3,
            "glBegin"
            | "glClear"
            | "glEnable"
            | "glDisable"
            | "glIsEnabled"
            | "glGetString"
            | "glDepthFunc"
            | "glDepthMask"
            | "glMatrixMode"
            | "glLoadMatrixf"
            | "glMultMatrixf"
            | "glLoadMatrixd"
            | "glMultMatrixd"
            | "glCullFace"
            | "glFrontFace"
            | "glIsTexture"
            | "glPointSize"
            | "glLineWidth"
            | "glShadeModel"
            | "glEnableClientState"
            | "glDisableClientState"
            | "glArrayElement"
            | "glActiveTexture"
            | "glActiveTextureARB"
            | "glClientActiveTexture"
            | "glClientActiveTextureARB"
            | "glDrawBuffer"
            | "glReadBuffer" => 1,
            "glClearDepth" | "glAlphaFunc" | "glBlendFunc" | "glBindTexture" | "glGenTextures"
            | "glDeleteTextures" | "glPixelStorei" | "glHint" | "glGetFloatv" | "glGetDoublev"
            | "glGetIntegerv" | "glGetBooleanv" | "glFogi" | "glFogf" | "glFogfv"
            | "glPolygonMode" => 2,
            "glTranslatef"
            | "glScalef"
            | "glTexEnvi"
            | "glTexEnvf"
            | "glTexEnvfv"
            | "glTexParameteri"
            | "glTexParameterf"
            | "glTexParameterfv"
            | "glTexParameteriv"
            | "glGetTexParameteriv"
            | "glNormalPointer"
            | "glDrawArrays" => 3,
            "glViewport" | "glScissor" | "glColorMask" | "glClearColor" | "glDepthRange"
            | "glRotatef" | "glColorPointer" | "glVertexPointer" | "glTexCoordPointer"
            | "glDrawElements" => 4,
            "glTranslated" | "glScaled" => 6,
            "glReadPixels" => 7,
            "glRotated" | "glCopyTexImage2D" | "glCopyTexSubImage2D" => 8,
            "glOrtho" | "glFrustum" => 12,
            "glTexImage2D" | "glTexSubImage2D" => 9,
            _ => return vertex::format(n).map(|fmt| fmt.slots()),
        }),
        _ => None,
    }
}
fn drawable(m: &Machine, dc: u32) -> Option<(u32, [u32; 2])> {
    let h = m.graphics.dc(dc).ok()?.hwnd;
    let size = if h != 0 {
        let r = m.gui.window(h).ok()?.bounds;
        [r.w() as u32, r.h() as u32]
    } else if m.gui.window.is_some() {
        let r = m.classic.client();
        [r.w() as u32, r.h() as u32]
    } else {
        [m.display.current.w, m.display.current.h]
    };
    Some((h, size.map(|v| v.clamp(1, 4096))))
}
fn pixel_format(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let Some((hwnd, _)) = drawable(m, a[0]) else {
        return crate::win::fail(m, 6, 0);
    };
    let valid = |p: u32| -> bool {
        m.memory
            .bytes(p, 40)
            .is_ok_and(|b| b[..4] == [40, 0, 1, 0] && b[8] == 0)
    };
    match n {
        "ChoosePixelFormat" => Ok(valid(a[1]) as u32),
        "DescribePixelFormat" => {
            if a[3] == 0 {
                return Ok(1);
            }
            if a[1] != 1 || a[2] < 40 {
                return crate::win::fail(m, 87, 0);
            }
            let d = m.memory.bytes_mut(a[3], 40)?;
            d.fill(0);
            // PFD_DOUBLEBUFFER | PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL
            d[..16].copy_from_slice(&[40, 0, 1, 0, 37, 0, 0, 0, 0, 24, 8, 16, 8, 8, 8, 0]);
            d[23] = 24;
            d[24] = 8;
            Ok(1)
        }
        "SetPixelFormat" => {
            if a[1] != 1 || !m.dx.gl.formats.insert(hwnd) {
                return crate::win::fail(m, 2000, 0);
            }
            Ok(1)
        }
        "GetPixelFormat" => Ok(m.dx.gl.formats.contains(&hwnd) as u32),
        _ => Ok(0),
    }
}

fn string(m: &mut Machine, rc: u32, key: u32) -> Result<u32> {
    if let Some(&p) = m.dx.gl.strings.get(&key) {
        return Ok(p);
    }
    let text: &[u8] = match key {
        0x1f00 => b"Stratum32\0",
        0x1f01 => b"Stratum32 WebGL2\0",
        0x1f02 => b"1.1 Stratum32\0",
        0x1f03 => b"GL_ARB_multitexture GL_EXT_bgra GL_EXT_texture_edge_clamp\0",
        _ => {
            m.dx.gl.contexts.get_mut(&rc).unwrap().fail(ENUM);
            return Ok(0);
        }
    };
    let p = m.heap.alloc(&mut m.memory, text.len() as u32, true)?;
    if p != 0 {
        m.memory.write(p, text)?;
        m.dx.gl.strings.insert(key, p);
    }
    Ok(p)
}

pub(crate) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let tid = m.sched.active_tid;
    let (dc, rc) = m.dx.gl.current.get(&tid).copied().unwrap_or_default();
    match n {
        "wglGetCurrentContext" => return Ok(rc),
        "wglGetCurrentDC" => return Ok(dc),
        "wglGetProcAddress" => {
            if rc == 0 {
                return Ok(0);
            }
            let sym = m.memory.string(a[0], false)?;
            return if argc("opengl32.dll", &sym).is_some() {
                m.imports.bind("opengl32.dll", &sym)
            } else {
                Ok(0)
            };
        }
        "wglCreateContext" => {
            let Some((hwnd, size)) = drawable(m, a[0]) else {
                return crate::win::fail(m, 6, 0);
            };
            let g = &mut m.dx.gl;
            if !g.formats.contains(&hwnd) {
                return crate::win::fail(m, 2000, 0);
            }
            if g.contexts.len() >= 16 {
                return crate::win::fail(m, 8, 0);
            }
            g.serial += 1;
            let id = 0x4700_0000 + g.serial;
            g.contexts.insert(id, Context::new(size));
            return Ok(id);
        }
        "wglMakeCurrent" => {
            if a[1] == 0 {
                m.dx.gl.current.remove(&tid);
                return Ok(1);
            }
            let Some((hwnd, size)) = drawable(m, a[0]) else {
                return crate::win::fail(m, 6, 0);
            };
            let g = &mut m.dx.gl;
            if !g.formats.contains(&hwnd) || !g.contexts.contains_key(&a[1]) {
                return crate::win::fail(m, 6, 0);
            }
            if g.current.iter().any(|(&t, &(_, r))| t != tid && r == a[1]) {
                return crate::win::fail(m, 170, 0);
            }
            g.current.insert(tid, (a[0], a[1]));
            let r = &mut m.dx.render;
            g.contexts.get_mut(&a[1]).unwrap().size = size;
            if (r.width, r.height) != (size[0], size[1]) || g.drawable != hwnd + 1 {
                [r.width, r.height] = size;
                g.drawable = hwnd + 1;
                r.batch = None;
                if r.enabled {
                    r.commands.extend([12, 1, r.width, r.height]);
                }
            }
            return Ok(1);
        }
        "wglDeleteContext" => {
            let g = &mut m.dx.gl;
            if g.current.iter().any(|(&t, &(_, r))| t != tid && r == a[0]) {
                return crate::win::fail(m, 170, 0);
            }
            let Some(ctx) = g.contexts.remove(&a[0]) else {
                return crate::win::fail(m, 6, 0);
            };
            if rc == a[0] {
                g.current.remove(&tid);
            }
            let r = &mut m.dx.render;
            if r.enabled {
                for t in ctx.textures.values() {
                    r.commands.extend([5, t.id]);
                }
            }
            if g.contexts.is_empty() {
                g.drawable = 0;
                r.width = 0;
                r.height = 0;
            }
            return Ok(1);
        }
        "SwapBuffers" | "wglSwapLayerBuffers" => {
            if rc == 0
                || a[0] != dc
                || drawable(m, dc).is_none()
                || a.get(1).is_some_and(|&v| v != 1)
            {
                return crate::win::fail(m, 6, 0);
            }
            let r = &mut m.dx.render;
            if r.enabled {
                r.commands.push(3);
            }
            r.frames += 1;
            m.clock_us = m.clock_us.max(r.last_present_us + 16667);
            r.last_present_us = m.clock_us;
            m.state = crate::State::Yield(crate::Yield::Poll);
            return Ok(1);
        }
        _ if gdi(n).is_some() => return pixel_format(m, n, a),
        _ if rc == 0 => return Ok(0),
        "glGetString" => return string(m, rc, a[0]),
        _ => {}
    }
    let ctx = m.dx.gl.contexts.get_mut(&rc).unwrap();
    let res = ctx.dispatch(&mut m.memory, &mut m.dx.render, &mut m.dx.gl.serial, n, a);
    match res {
        Ok(v) => Ok(v),
        Err(err) => {
            ctx.fail(err);
            Ok(0)
        }
    }
}

impl Context {
    fn is_enabled(&self, cap: u32) -> bool {
        if cap == TEX {
            self.tex_on[self.active]
        } else {
            self.enabled.contains(&cap)
        }
    }
    fn get(&self, mem: &mut Memory, n: &str, a: &[u32]) -> GlResult<()> {
        let mut v = Vec::new();
        match a[0] {
            0xba2 => v.extend(self.viewport.map(|u| u as i32 as f32)),
            0xc10 => v.extend(self.scissor.map(|u| u as i32 as f32)),
            0xba6 => v.extend(self.mat[0]),
            0xba7 => v.extend(self.mat[1]),
            0xba8 => v.extend(self.mat[2 + self.active]),
            0xb00 => v.extend(self.current.color),
            0xc22 => v.extend(self.clear),
            0xb70 => v.extend(self.depth),
            0xb73 => v.push(self.clear_depth),
            key => {
                let value = match key {
                    0xd33 => 4096,
                    0xb30 => self.lists.mode(),
                    0xb31 => 32,
                    0xb32 => self.lists.base,
                    0xb33 => self.lists.index(),
                    0x84e2 => 2,
                    0x84e0 => 0x84c0 + self.active as u32,
                    0x84e1 => 0x84c0 + self.client as u32,
                    0x8069 => self.bound[self.active],
                    0xba0 => self.mode,
                    0xb74 => self.depth_func,
                    0xb72 => self.depth_write as u32,
                    0xcf5 => self.unpack,
                    0xd05 => self.pack,
                    0xd02 => self.pack_row,
                    0xcf2 => self.row_length,
                    0xd52..=0xd54 => 8,
                    0xd56 => 24,
                    0xd55 => 0,
                    0xd57 | 0xd31 => 8,
                    0xb54 => {
                        if self.flat {
                            0x1d00
                        } else {
                            0x1d01
                        }
                    }
                    0xb91..=0xb98 => self.stencil[[7, 0, 2, 4, 5, 6, 1, 3][(key - 0xb91) as usize]],
                    0xc32 | 0xc31 => 1,
                    0xd36 | 0xd38 | 0xd39 => 32,
                    0xb71
                    | 0xbe2
                    | 0xbc0
                    | 0xc11
                    | 0xb44
                    | TEX
                    | 0xb60
                    | 0xb90
                    | 0x8037
                    | 0xb50
                    | 0xb57
                    | 0xba1
                    | 0x4000..=0x4007 => self.is_enabled(key) as u32,
                    _ => return Err(ENUM),
                };
                if n == "glGetIntegerv" {
                    return mem.write_u32(a[1], value).map_err(|_| OP);
                }
                v.push(value as f32);
            }
        }
        let len = match n {
            "glGetDoublev" => 8,
            "glGetBooleanv" => 1,
            _ => 4,
        };
        let dst = mem.bytes_mut(a[1], len * v.len()).map_err(|_| OP)?;
        for (d, x) in dst.chunks_mut(len).zip(v) {
            match n {
                "glGetBooleanv" => d[0] = (x != 0.) as u8,
                "glGetDoublev" => d.copy_from_slice(&(x as f64).to_le_bytes()),
                "glGetFloatv" => d.copy_from_slice(&x.to_le_bytes()),
                _ => d.copy_from_slice(&(x as i32).to_le_bytes()),
            }
        }
        Ok(())
    }
    fn call(
        &mut self,
        mem: &mut Memory,
        r: &mut Render,
        seq: &mut u32,
        n: &str,
        a: &[u32],
    ) -> GlResult<u32> {
        if let Some(fmt) = vertex::format(n) {
            self.immediate(mem, fmt, a)?;
            return Ok(0);
        }
        if self.primitive.is_some()
            && !matches!(n, "glArrayElement" | "glEnd")
            && !n.starts_with("glMaterial")
        {
            return Err(OP);
        }
        match n {
            "glGetError" => return Ok(std::mem::take(&mut self.error)),
            "glGetBooleanv" | "glGetFloatv" | "glGetDoublev" | "glGetIntegerv" => {
                self.get(mem, n, a)?
            }
            "glEnable" | "glDisable" => {
                let on = n == "glEnable";
                match a[0] {
                    TEX => self.tex_on[self.active] = on,
                    0xb71
                    | 0xbe2
                    | 0xbc0
                    | 0xc11
                    | 0xb44
                    | 0xb60
                    | 0xbd0
                    | 0xb90
                    | 0x8037
                    | 0xb50
                    | 0xb57
                    | 0xba1
                    | 0x4000..=0x4007 => {
                        if on {
                            self.enabled.insert(a[0]);
                        } else {
                            self.enabled.remove(&a[0]);
                        }
                    }
                    _ => return Err(ENUM),
                }
            }
            "glIsEnabled" => return Ok(self.is_enabled(a[0]) as u32),
            "glViewport" | "glScissor" => {
                if (a[2] as i32) < 0 || (a[3] as i32) < 0 {
                    return Err(VALUE);
                }
                let rect = [a[0], a[1], a[2].min(16384), a[3].min(16384)];
                if n == "glViewport" {
                    self.viewport = rect
                } else {
                    self.scissor = rect
                }
            }
            "glClearColor" => {
                self.clear = std::array::from_fn(|i| f32::from_bits(a[i]).clamp(0., 1.))
            }
            "glColorMask" => {
                self.mask = a
                    .iter()
                    .enumerate()
                    .fold(0, |x, (i, v)| x | (((v & 255 != 0) as u32) << i))
            }
            "glClearDepth" => self.clear_depth = double(a, 0).clamp(0., 1.),
            "glDepthRange" => self.depth = [double(a, 0).clamp(0., 1.), double(a, 1).clamp(0., 1.)],
            "glClear" => {
                if a[0] & !0x4700 != 0 {
                    return Err(VALUE);
                }
                if r.enabled {
                    self.raster(r);
                    let bits = ((a[0] >> 14) & 1)
                        | ((a[0] >> 8) & 4)
                        | if self.depth_write { (a[0] >> 7) & 2 } else { 0 };
                    let [x, y, w, h] = if self.is_enabled(0xc11) {
                        self.scissor
                    } else {
                        [0, 0, self.size[0], self.size[1]]
                    };
                    r.commands.extend([
                        2,
                        bits,
                        vertex::pack(self.clear),
                        self.clear_depth.to_bits(),
                        x,
                        self.size[1].wrapping_sub(y).wrapping_sub(h),
                        w,
                        h,
                    ]);
                }
            }
            "glDepthMask" => self.depth_write = a[0] & 255 != 0,
            "glAlphaFunc" | "glDepthFunc" => {
                if !(0x200..=0x207).contains(&a[0]) {
                    return Err(ENUM);
                }
                if n == "glAlphaFunc" {
                    self.alpha = [
                        a[0],
                        (f32::from_bits(a[1]).clamp(0., 1.) * 255.).round() as u32,
                    ]
                } else {
                    self.depth_func = a[0]
                }
            }
            "glBlendFunc" => self.blend = [vertex::blend(a[0])?, vertex::blend(a[1])?],
            "glCullFace" => {
                if !matches!(a[0], 0x404 | 0x405 | 0x408) {
                    return Err(ENUM);
                }
                self.cull = a[0];
            }
            "glFrontFace" => {
                if !matches!(a[0], 0x900 | 0x901) {
                    return Err(ENUM);
                }
                self.winding = a[0];
            }
            "glPointSize" | "glLineWidth" => {
                let x = f32::from_bits(a[0]);
                if x <= 0. {
                    return Err(VALUE);
                }
                if n == "glPointSize" {
                    self.point = x
                } else if x != 1. {
                    return Err(VALUE);
                }
            }
            "glFogi" | "glFogf" | "glFogfv" => {
                let val = |i| {
                    if n == "glFogfv" {
                        scalar(mem, a[1], FLOAT, i, false)
                    } else if n == "glFogi" {
                        Ok(a[1] as i32 as f32)
                    } else {
                        Ok(f32::from_bits(a[1]))
                    }
                };
                match a[0] {
                    0xb65 => self.fog[0] = val(0)?,
                    0xb62 => self.fog[1] = val(0)?,
                    0xb63 => self.fog[2] = val(0)?,
                    0xb64 => self.fog[3] = val(0)?,
                    0xb66 if n == "glFogfv" => {
                        self.fog_color = [val(0)?, val(1)?, val(2)?, val(3)?]
                    }
                    _ => return Err(ENUM),
                }
            }
            "glBegin"
            | "glEnd"
            | "glArrayElement"
            | "glVertexPointer"
            | "glNormalPointer"
            | "glColorPointer"
            | "glTexCoordPointer"
            | "glEnableClientState"
            | "glDisableClientState"
            | "glDrawArrays"
            | "glDrawElements" => self.geometry(mem, r, n, a)?,
            "glActiveTextureARB"
            | "glActiveTexture"
            | "glClientActiveTextureARB"
            | "glClientActiveTexture" => {
                let i = a[0].wrapping_sub(0x84c0) as usize;
                if i >= UNITS {
                    return Err(ENUM);
                }
                if n.starts_with("glClient") {
                    self.client = i
                } else {
                    self.active = i
                }
            }
            "glFlush" | "glFinish" | "glHint" => {} // Commands are ordered at every slice boundary.
            "glShadeModel" if matches!(a[0], 0x1d00 | 0x1d01) => self.flat = a[0] == 0x1d00,
            "glPolygonOffset" => self.offset = [a[0], a[1]],
            "glClearStencil" => self.stencil[7] = a[0] & 255,
            "glStencilMask" => self.stencil[3] = a[0] & 255,
            "glStencilFunc" => {
                if !(0x200..=0x207).contains(&a[0]) {
                    return Err(ENUM);
                }
                self.stencil[..3].copy_from_slice(&[
                    a[0],
                    (a[1] as i32).clamp(0, 255) as u32,
                    a[2] & 255,
                ]);
            }
            "glStencilOp" => {
                if a.iter()
                    .any(|x| !matches!(*x, 0 | 0x150a | 0x1e00..=0x1e03 | 0x8507 | 0x8508))
                {
                    return Err(ENUM);
                }
                self.stencil[4..7].copy_from_slice(&a[..3]);
            }
            _ if lighting::handles(n) => self.set_light(lighting::decode(mem, n, a)?)?,
            "glDrawBuffer" | "glReadBuffer" if matches!(a[0], 0x404 | 0x405) => {}
            "glPolygonMode" if a[1] == 0x1b02 => {}
            "glShadeModel" | "glPolygonMode" | "glDrawBuffer" | "glReadBuffer" => return Err(ENUM),
            "glReadPixels" => self.read_pixels(mem, r, a)?,
            "glPixelStorei"
            | "glCopyTexImage2D"
            | "glCopyTexSubImage2D"
            | "glBindTexture"
            | "glDeleteTextures"
            | "glGenTextures"
            | "glIsTexture"
            | "glTexImage2D"
            | "glTexSubImage2D"
            | "glGetTexParameteriv"
            | "glTexParameteri"
            | "glTexParameterf"
            | "glTexParameteriv"
            | "glTexParameterfv"
            | "glTexEnvi"
            | "glTexEnvf"
            | "glTexEnvfv" => return self.texture(mem, r, seq, n, a, None),
            _ => self.matrix(mem, n, a)?,
        }
        Ok(0)
    }
}
