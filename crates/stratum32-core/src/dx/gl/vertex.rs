use super::*;
use matrix::{multiply, transform};

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pos: [f32; 4],
    pub color: [f32; 4],
    normal: [f32; 3],
    uv: [[f32; 4]; 2],
}
impl Default for Vertex {
    fn default() -> Self {
        Self {
            pos: [0., 0., 0., 1.],
            color: [1.; 4],
            normal: [0., 0., 1.],
            uv: [[0., 0., 0., 1.]; 2],
        }
    }
}
#[derive(Default, Clone, Copy)]
pub(super) struct Array {
    enabled: bool,
    ptr: u32,
    stride: u32,
    ty: u32,
    size: usize,
}
pub(super) fn pack(c: [f32; 4]) -> u32 {
    let [r, g, b, a] = c.map(|f| (f.clamp(0., 1.) * 255.).round() as u32);
    a << 24 | r << 16 | g << 8 | b
}
pub(super) fn blend(x: u32) -> GlResult<u32> {
    Ok(match x {
        0 | 1 => x + 1,
        0x300..=0x308 => x - 0x300 + 3,
        _ => return Err(ENUM),
    })
}
fn width(t: u32) -> GlResult<u32> {
    match t {
        0x1400 | 0x1401 => Ok(1),
        0x1402 | 0x1403 => Ok(2),
        0x1404..=FLOAT => Ok(4),
        DOUBLE => Ok(8),
        _ => Err(ENUM),
    }
}
fn number(raw: u32, ty: u32, normalized: bool) -> GlResult<f32> {
    let (v, scale) = match ty {
        0x1400 => (raw as i8 as f32, 127.),
        0x1401 => (raw as u8 as f32, 255.),
        0x1402 => (raw as i16 as f32, 32767.),
        0x1403 => (raw as u16 as f32, 65535.),
        0x1404 => (raw as i32 as f32, i32::MAX as f32),
        0x1405 => (raw as f32, u32::MAX as f32),
        FLOAT => return Ok(f32::from_bits(raw)),
        _ => return Err(ENUM),
    };
    Ok(if normalized { (v / scale).max(-1.) } else { v })
}
pub(super) fn scalar(mem: &Memory, base: u32, ty: u32, i: usize, norm: bool) -> GlResult<f32> {
    let len = width(ty)?;
    let p = base.checked_add(i as u32 * len).ok_or(OP)?;
    let raw = match len {
        1 => mem.read_u8(p).map_err(|_| OP)? as u32,
        2 => mem.read_u16(p).map_err(|_| OP)? as u32,
        8 => {
            return Ok(
                f64::from_le_bytes(mem.bytes(p, 8).map_err(|_| OP)?.try_into().unwrap()) as f32,
            )
        }
        _ => mem.read_u32(p).map_err(|_| OP)?,
    };
    number(raw, ty, norm)
}

// The x86 stack contains extended small integers and two slots per GLdouble.
// Vector forms always take one checked guest pointer.
pub(super) struct Format {
    attr: usize,
    size: usize,
    ty: u32,
    vector: bool,
    multi: bool,
}
impl Format {
    pub fn slots(&self) -> u32 {
        self.multi as u32
            + if self.vector {
                1
            } else {
                self.size as u32 * if self.ty == DOUBLE { 2 } else { 1 }
            }
    }
}
pub(super) fn format(n: &str) -> Option<Format> {
    let (attr, rest, multi) = if let Some(s) = n.strip_prefix("glVertex") {
        (0, s, false)
    } else if let Some(s) = n.strip_prefix("glColor") {
        (1, s, false)
    } else if let Some(s) = n.strip_prefix("glNormal") {
        (2, s, false)
    } else if let Some(s) = n.strip_prefix("glTexCoord") {
        (3, s, false)
    } else {
        let s = n.strip_prefix("glMultiTexCoord")?;
        (3, s.strip_suffix("ARB").unwrap_or(s), true)
    };
    let size = rest.as_bytes().first()?.checked_sub(b'0')? as usize;
    if !(match attr {
        0 => 2..=4,
        1 => 3..=4,
        2 => 3..=3,
        _ => 1..=4,
    })
    .contains(&size)
    {
        return None;
    }
    let rest = &rest[1..];
    let vector = rest.ends_with('v');
    let ty = match rest.strip_suffix('v').unwrap_or(rest) {
        "s" => 0x1402,
        "i" => 0x1404,
        "f" => FLOAT,
        "d" => DOUBLE,
        "b" if attr == 1 || attr == 2 => 0x1400,
        "ub" if attr == 1 => 0x1401,
        "us" if attr == 1 => 0x1403,
        "ui" if attr == 1 => 0x1405,
        _ => return None,
    };
    Some(Format {
        attr,
        size,
        ty,
        vector,
        multi,
    })
}
impl Context {
    fn append_vertex(&mut self) {
        let mut v = self.current;
        if self.is_enabled(0xb50) {
            v.color = self.shade(v.pos, v.normal, v.color);
        }
        self.vertices.push(v);
    }
    pub(super) fn attribute(&mut self, attr: usize, v: [f32; 4]) -> GlResult<()> {
        match attr {
            0 => {
                if self.primitive.is_none() {
                    return Err(OP);
                }
                if self.vertices.len() >= MAX_VERTICES {
                    return Err(OOM);
                }
                self.current.pos = v;
                self.append_vertex();
            }
            1 => self.current.color = v,
            2 => self.current.normal.copy_from_slice(&v[..3]),
            _ => self.current.uv[attr - 3] = v,
        }
        Ok(())
    }
    pub(super) fn immediate(&mut self, mem: &Memory, fmt: Format, args: &[u32]) -> GlResult<()> {
        let (attr, v) = Self::decode(mem, fmt, args)?;
        self.attribute(attr, v)
    }
    pub(super) fn decode(mem: &Memory, fmt: Format, args: &[u32]) -> GlResult<(usize, [f32; 4])> {
        let mut v = [0., 0., 0., 1.];
        let attr = if fmt.multi {
            let i = args[0].wrapping_sub(0x84c0) as usize;
            if i >= UNITS {
                return Err(ENUM);
            }
            fmt.attr + i
        } else {
            fmt.attr
        };
        let a = &args[fmt.multi as usize..];
        for (i, x) in v.iter_mut().take(fmt.size).enumerate() {
            *x = if fmt.vector {
                scalar(mem, a[0], fmt.ty, i, attr == 1 || attr == 2)?
            } else if fmt.ty == DOUBLE {
                double(a, i)
            } else {
                number(a[i], fmt.ty, attr == 1 || attr == 2)?
            };
        }
        Ok((attr, v))
    }
    fn element(&mut self, mem: &Memory, index: u32) -> GlResult<()> {
        // Vertex comes last because it snapshots all other attributes.
        for attr in [1, 2, 3, 4, 0] {
            let d = self.arrays[attr];
            if !d.enabled {
                continue;
            }
            let addr = d
                .ptr
                .checked_add(index.checked_mul(d.stride).ok_or(OP)?)
                .ok_or(OP)?;
            let mut v = [0., 0., 0., 1.];
            for (i, x) in v.iter_mut().take(d.size).enumerate() {
                *x = scalar(mem, addr, d.ty, i, attr == 1 || attr == 2)?;
            }
            self.attribute(attr, v)?;
        }
        Ok(())
    }
    pub(super) fn geometry(
        &mut self,
        mem: &Memory,
        r: &mut Render,
        n: &str,
        a: &[u32],
    ) -> GlResult<()> {
        match n {
            "glBegin" => {
                if a[0] > 9 {
                    return Err(ENUM);
                }
                self.primitive = Some(a[0]);
                self.vertices.clear();
            }
            "glEnd" => {
                let mode = self.primitive.take().ok_or(OP)?;
                self.draw(r, mode);
            }
            "glArrayElement" => self.element(mem, a[0])?,
            "glEnableClientState" | "glDisableClientState" => {
                let attr = match a[0] {
                    0x8074 => 0,
                    0x8076 => 1,
                    0x8075 => 2,
                    0x8078 => 3 + self.client,
                    _ => return Err(ENUM),
                };
                self.arrays[attr].enabled = n == "glEnableClientState";
            }
            "glDrawArrays" | "glDrawElements" => {
                if a[0] > 9 {
                    return Err(ENUM);
                }
                let indexed = n == "glDrawElements";
                let count = if indexed { a[1] } else { a[2] };
                if count as usize > MAX_VERTICES || (!indexed && (a[1] as i32) < 0) {
                    return Err(VALUE);
                }
                if indexed && !matches!(a[2], 0x1401 | 0x1403 | 0x1405) {
                    return Err(ENUM);
                }
                if !self.arrays[0].enabled || count == 0 {
                    return Ok(());
                }
                let saved = self.current;
                self.primitive = Some(a[0]);
                self.vertices.clear();
                let res = (0..count).try_for_each(|i| {
                    let index = if indexed {
                        let p = a[3].checked_add(i * width(a[2])?).ok_or(OP)?;
                        match a[2] {
                            0x1401 => mem.read_u8(p).map_err(|_| OP)? as u32,
                            0x1403 => mem.read_u16(p).map_err(|_| OP)? as u32,
                            _ => mem.read_u32(p).map_err(|_| OP)?,
                        }
                    } else {
                        a[1] + i
                    };
                    self.element(mem, index)
                });
                self.primitive = None;
                self.current = saved;
                res?;
                self.draw(r, a[0]);
            }
            _ => {
                let (attr, size) = match n {
                    "glVertexPointer" if (2..=4).contains(&a[0]) => (0, a[0]),
                    "glColorPointer" if (3..=4).contains(&a[0]) => (1, a[0]),
                    "glNormalPointer" => (2, 3),
                    "glTexCoordPointer" if (1..=4).contains(&a[0]) => (3 + self.client, a[0]),
                    _ => return Err(VALUE),
                };
                let &[ty, stride, ptr] = &a[a.len() - 3..] else {
                    return Err(OP);
                };
                if (stride as i32) < 0 {
                    return Err(VALUE);
                }
                let bytes = width(ty)?;
                let d = &mut self.arrays[attr];
                d.ptr = ptr;
                d.size = size as usize;
                d.stride = if stride == 0 { size * bytes } else { stride };
                d.ty = ty;
            }
        }
        Ok(())
    }
    // Command 14 supplies raster state absent from the legacy D3D8 header.
    pub(super) fn raster(&self, r: &mut Render) {
        r.batch = None;
        r.commands.extend([
            14,
            self.mask,
            if self.is_enabled(0xb44) { self.cull } else { 0 },
            self.winding,
            self.point.to_bits(),
            self.is_enabled(0xc11) as u32,
        ]);
        r.commands.extend(self.scissor);
        r.commands.extend(self.fog.map(f32::to_bits));
        r.commands.push(self.is_enabled(0xb90) as u32);
        r.commands.extend(self.stencil);
        r.commands.push(self.is_enabled(0x8037) as u32);
        r.commands.extend(self.offset);
    }
    // Display lists hold the values of enabled arrays at compile time.
    // Unspecified attributes still come from the caller at replay time.
    pub(super) fn capture_arrays(
        &mut self,
        mem: &Memory,
        n: &str,
        a: &[u32],
    ) -> GlResult<(Vec<Vertex>, [bool; 5])> {
        let saved = (self.current, self.primitive);
        let mut vertices = std::mem::take(&mut self.vertices);
        let element = n == "glArrayElement";
        self.primitive = element.then_some(0);
        let lit = self.enabled.remove(&0xb50);
        let res = self.geometry(mem, &mut Render::default(), n, a);
        if lit {
            self.enabled.insert(0xb50);
        }
        if element && self.vertices.is_empty() {
            self.vertices.push(self.current);
        }
        self.current = saved.0;
        self.primitive = saved.1;
        std::mem::swap(&mut vertices, &mut self.vertices);
        res?;
        Ok((vertices, self.arrays.map(|a| a.enabled)))
    }
    pub(super) fn replay_arrays(
        &mut self,
        r: &mut Render,
        mode: Option<u32>,
        values: &[Vertex],
        enabled: [bool; 5],
    ) -> GlResult<()> {
        if mode.is_some() && self.primitive.is_some() {
            return Err(OP);
        }
        let saved = self.current;
        if mode.is_some() {
            self.vertices.clear();
        }
        for v in values {
            if enabled[1] {
                self.current.color = v.color;
            }
            if enabled[2] {
                self.current.normal = v.normal;
            }
            for i in 0..2 {
                if enabled[3 + i] {
                    self.current.uv[i] = v.uv[i];
                }
            }
            if enabled[0] {
                if mode.is_some() {
                    self.current.pos = v.pos;
                    self.append_vertex();
                } else {
                    self.attribute(0, v.pos)?;
                }
            }
        }
        if let Some(kind) = mode {
            self.current = saved;
            self.draw(r, kind);
        }
        Ok(())
    }
    fn draw(&self, r: &mut Render, mode: u32) {
        let n = self.vertices.len();
        if n == 0 || !r.enabled {
            return;
        }
        // Expand strips and fans when flat shading needs one provoking
        // color per primitive. Adjacent faces no longer share colors.
        let flat = self.flat;
        let kind = match mode {
            2 | 3 if flat => 2,
            5 | 6 | 9 if flat => 4,
            0 => 1,
            1 => 2,
            2 | 3 => 3,
            4 | 7 | 8 => 4,
            5 => 5,
            _ => 6,
        };
        let count = match mode {
            1 if flat => n / 2 * 2,
            2 if flat => n * 2,
            3 if flat => n.saturating_sub(1) * 2,
            4 if flat => n / 3 * 3,
            5 | 6 | 9 if flat => n.saturating_sub(2) * 3,
            2 => n + 1,
            7 => n / 4 * 6,
            8 => (n / 2).saturating_sub(1) * 6,
            _ => n,
        };
        if count == 0 {
            return;
        }
        let mut sampler = [0u32; 4];
        let mut handles = [0u32; 2];
        let mut ops = [[0u32; 6]; 2];
        for i in 0..2 {
            if !self.tex_on[i] {
                ops[i][0] = 1;
                continue;
            }
            let Some(tex) = self
                .textures
                .get(&self.bound[i])
                .filter(|t| t.levels.contains_key(&0))
            else {
                continue;
            };
            handles[i] = tex.id;
            for (s, v) in sampler.iter_mut().zip(tex.sampling()) {
                *s |= v << (i * 16);
            }
            let op = match self.env[i] {
                0x1e01 => 2,
                0x104 => 7,
                0x2101 => 13,
                _ => 4,
            };
            ops[i] = [op, 2, 1, if op == 13 { 3 } else { op }, 2, 1];
        }
        self.raster(r);
        let out = &mut r.commands;
        let [x, y, w, h] = self.viewport;
        out.extend([
            7,
            kind,
            count as u32,
            handles[0],
            x,
            self.size[1].wrapping_sub(y).wrapping_sub(h),
            w,
            h,
        ]);
        out.extend(self.depth.map(f32::to_bits));
        out.extend([
            self.is_enabled(0xb71) as u32,
            self.depth_write as u32,
            self.depth_func - 0x1ff,
            self.is_enabled(0xbe2) as u32,
            self.blend[0],
            self.blend[1],
            self.is_enabled(0xbc0) as u32,
            self.alpha[1],
            self.alpha[0] - 0x1ff,
            u32::MAX,
            self.is_enabled(0xb60) as u32,
            pack(self.fog_color),
            self.fog[2].to_bits(),
            self.fog[3].to_bits(),
        ]);
        out.extend(ops[0]);
        out.extend(sampler);
        out.push(handles[1]);
        out.extend(ops[1]);
        let mvp = multiply(&self.mat[1], &self.mat[0]);
        for i in 0..count {
            let j = match mode {
                2 | 3 if flat => (i / 2 + i % 2) % n,
                5 if flat && i / 3 % 2 != 0 => i / 3 + [1, 0, 2][i % 3],
                5 if flat => i / 3 + i % 3,
                6 | 9 if flat => {
                    if i.is_multiple_of(3) {
                        0
                    } else {
                        i / 3 + i % 3
                    }
                }
                2 => i % n,
                7 => i / 6 * 4 + [0, 1, 2, 0, 2, 3][i % 6],
                8 => i / 6 * 2 + [0, 1, 3, 0, 3, 2][i % 6],
                _ => i,
            };
            let v = &self.vertices[j];
            let mut p = transform(&mvp, v.pos);
            // The shared vertex stage maps D3D [0,w] back into GL [-w,w].
            p[2] = 0.5 * (p[2] + p[3]);
            out.extend(p.map(f32::to_bits));
            let color = if flat {
                let last = match mode {
                    1 => i / 2 * 2 + 1,
                    2 | 3 => (i / 2 + 1) % n,
                    4 => i / 3 * 3 + 2,
                    5 | 6 => i / 3 + 2,
                    7 => i / 6 * 4 + 3,
                    8 => i / 6 * 2 + 3,
                    9 => 0,
                    _ => j,
                };
                self.vertices[last].color
            } else {
                v.color
            };
            out.push(pack(color));
            for unit in 0..2 {
                let uv = transform(&self.mat[unit + 2], v.uv[unit]);
                out.extend([uv[0].to_bits(), uv[1].to_bits()]);
            }
        }
    }
}
