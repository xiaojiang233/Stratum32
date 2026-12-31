//! D3D8/9 images, D3D9 mip chains and buffers. Texture surface views retain their owner.
use super::*;
use crate::gdi::Rect;
#[derive(Clone, Copy, Default)]
pub(super) struct Resource {
    pub data: u32,
    pub size: u32,
    pub w: u32,
    pub h: u32,
    pub fmt: u32,
    pub bpp: u32,
    pub usage: u32,
    pub pool: u32,
    pub fvf: u32,
    pub owner: u32,
    pub locked: bool,
    pub dirty: bool,
    pub samples: u32,
    // Base textures own one contiguous allocation. Views reference just
    // the corresponding subresource, never the adjacent levels.
    // Mips are contiguous. A cube stores six faces per level, a volume
    // stores depth slices. 'size' and pitch always describe one plane.
    cube: bool,
    depth: u32,
    face: u32,
    levels: u32,
    pub level: u32,
}
pub(super) const DXT1: u32 = 0x3154_5844;
pub(super) const DXT3: u32 = 0x3354_5844;
pub(super) const DXT5: u32 = 0x3554_5844;

fn is_dxt(fmt: u32) -> bool {
    matches!(fmt, DXT1 | DXT3 | DXT5)
}

fn rgb565(c: u16) -> [u8; 3] {
    [
        (((c >> 11) & 31) * 255 / 31) as u8,
        (((c >> 5) & 63) * 255 / 63) as u8,
        ((c & 31) * 255 / 31) as u8,
    ]
}

fn decode_dxt_block_color(c0: u16, c1: u16, allow_punch: bool) -> [[u8; 4]; 4] {
    let a = rgb565(c0);
    let b = rgb565(c1);
    let mix = |p: u8, q: u8, wp: u16, wq: u16, div: u16| -> u8 {
        ((p as u16 * wp + q as u16 * wq) / div) as u8
    };
    if c0 > c1 || !allow_punch {
        [
            [a[0], a[1], a[2], 255],
            [b[0], b[1], b[2], 255],
            [
                mix(a[0], b[0], 2, 1, 3),
                mix(a[1], b[1], 2, 1, 3),
                mix(a[2], b[2], 2, 1, 3),
                255,
            ],
            [
                mix(a[0], b[0], 1, 2, 3),
                mix(a[1], b[1], 1, 2, 3),
                mix(a[2], b[2], 1, 2, 3),
                255,
            ],
        ]
    } else {
        [
            [a[0], a[1], a[2], 255],
            [b[0], b[1], b[2], 255],
            [
                mix(a[0], b[0], 1, 1, 2),
                mix(a[1], b[1], 1, 1, 2),
                mix(a[2], b[2], 1, 1, 2),
                255,
            ],
            [0, 0, 0, 0],
        ]
    }
}

fn decode_dxt(fmt: u32, w: u32, h: u32, src: &[u8]) -> Vec<u32> {
    let bw = w.div_ceil(4) as usize;
    let bh = h.div_ceil(4) as usize;
    let block_bytes = if fmt == DXT1 { 8 } else { 16 };
    let mut out = vec![0u32; (w * h) as usize];
    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * block_bytes;
            let block = &src[off..off + block_bytes];
            let (alpha_block, color_block) = if fmt == DXT1 {
                (None, block)
            } else {
                (Some(&block[..8]), &block[8..16])
            };
            let c0 = u16::from_le_bytes([color_block[0], color_block[1]]);
            let c1 = u16::from_le_bytes([color_block[2], color_block[3]]);
            let bits = u32::from_le_bytes(color_block[4..8].try_into().unwrap());
            let pal = decode_dxt_block_color(c0, c1, fmt == DXT1);
            let mut alphas = [255u8; 16];
            if let Some(ab) = alpha_block {
                if fmt == DXT3 {
                    for i in 0..16 {
                        let nib = (ab[i / 2] >> ((i & 1) * 4)) & 0xf;
                        alphas[i] = nib * 17;
                    }
                } else {
                    let a0 = ab[0] as u16;
                    let a1 = ab[1] as u16;
                    let mut lut = [0u8; 8];
                    lut[0] = a0 as u8;
                    lut[1] = a1 as u8;
                    if a0 > a1 {
                        for k in 1..=6u16 {
                            lut[k as usize + 1] = (((7 - k) * a0 + k * a1) / 7) as u8;
                        }
                    } else {
                        for k in 1..=4u16 {
                            lut[k as usize + 1] = (((5 - k) * a0 + k * a1) / 5) as u8;
                        }
                        lut[6] = 0;
                        lut[7] = 255;
                    }
                    let mut idx_bits = 0u64;
                    for (k, &byte) in ab[2..8].iter().enumerate() {
                        idx_bits |= (byte as u64) << (k * 8);
                    }
                    for (i, slot) in alphas.iter_mut().enumerate() {
                        *slot = lut[((idx_bits >> (i * 3)) & 7) as usize];
                    }
                }
            }
            for py in 0..4usize {
                let y = by * 4 + py;
                if y >= h as usize {
                    break;
                }
                for px in 0..4usize {
                    let x = bx * 4 + px;
                    if x >= w as usize {
                        break;
                    }
                    let ti = py * 4 + px;
                    let mut rgba = pal[((bits >> (ti * 2)) & 3) as usize];
                    if fmt != DXT1 {
                        rgba[3] = alphas[ti];
                    }
                    out[y * w as usize + x] = u32::from_le_bytes(rgba);
                }
            }
        }
    }
    out
}

impl Resource {
    fn image(w: u32, h: u32, fmt: u32, usage: u32, pool: u32) -> Result<Self> {
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return Err(format!("invalid image size {w}x{h}"));
        }
        if is_dxt(fmt) {
            let bw = w.div_ceil(4);
            let bh = h.div_ceil(4);
            let block_bytes = if fmt == DXT1 { 8 } else { 16 };
            return Ok(Self {
                w,
                h,
                fmt,
                bpp: 0,
                usage,
                pool,
                size: bw * bh * block_bytes,
                ..Self::default()
            });
        }
        let bpp = match fmt {
            20 => 3,
            21 | 22 | 63 => 4,
            60 => 2,
            71 | 75 | 77 | 79 if usage & 2 != 0 => 4,
            23..=26 | 29 | 30 | 70 | 73 | 80 => 2,
            28 | 50 => 1,
            _ => return Err(format!("unsupported D3DFORMAT {fmt}")),
        };
        Ok(Self {
            w,
            h,
            fmt,
            bpp,
            usage,
            pool,
            size: w * h * bpp,
            ..Self::default()
        })
    }
    fn levels(self) -> u32 {
        self.levels.max(1)
    }

    fn planes(self) -> u32 {
        if self.cube {
            6
        } else {
            self.depth.max(1)
        }
    }

    fn cube_face(mut self, face: u32) -> Option<Self> {
        if !self.cube || face >= 6 {
            return None;
        }
        self.data = self.data.checked_add(self.size.checked_mul(face)?)?;
        self.face = face;
        self.cube = false;
        Some(self)
    }

    fn lock_key(self, h: u32) -> (u32, u32) {
        (
            if self.owner == 0 { h } else { self.owner },
            self.level | self.face << 8,
        )
    }

    fn mip(self, level: u32) -> Option<Self> {
        if level >= self.levels() {
            return None;
        }
        let mut v = self;
        for i in 1..=level {
            let next = v.data.checked_add(v.size.checked_mul(v.planes())?)?;
            let depth = if v.depth == 0 {
                0
            } else {
                (v.depth / 2).max(1)
            };
            v = Self::image((v.w / 2).max(1), (v.h / 2).max(1), v.fmt, v.usage, v.pool).ok()?;
            v.data = next;
            v.cube = self.cube;
            v.depth = depth;
            v.level = i;
        }
        Some(v)
    }

    fn allocation_size(self) -> Result<u32> {
        let last = self.mip(self.levels() - 1).ok_or("invalid mip chain")?;
        (last.data - self.data)
            .checked_add(
                last.size
                    .checked_mul(last.planes())
                    .ok_or("image size overflow")?,
            )
            .ok_or_else(|| "texture allocation overflow".into())
    }

    fn pitch(self) -> u32 {
        if is_dxt(self.fmt) {
            self.w.div_ceil(4) * if self.fmt == DXT1 { 8 } else { 16 }
        } else {
            self.w * self.bpp
        }
    }
    fn rect(self) -> Rect {
        Rect::xywh(0, 0, self.w as i32, self.h as i32)
    }
    fn offset(self, x: i32, y: i32) -> u32 {
        if is_dxt(self.fmt) {
            let block_bytes = if self.fmt == DXT1 { 8 } else { 16 };
            self.data + (y as u32 / 4) * self.pitch() + (x as u32 / 4) * block_bytes
        } else {
            self.data + y as u32 * self.pitch() + x as u32 * self.bpp
        }
    }
}
impl Machine {
    pub(super) fn drop_resource(&mut self, h: u32) -> Result<()> {
        if let Some(v) = self.dx.render.resources.remove(&h) {
            self.dx.render.image_locks.retain(|_, who| *who != h);
            if v.owner != 0 {
                self.release(v.owner)?;
            } else {
                self.heap.free(v.data);
                if self.dx.render.enabled && v.h != 0 {
                    self.dx.render.commands.extend([5, h]);
                }
            }
        }
        Ok(())
    }
    pub(super) fn resource(&self, h: u32) -> Result<Resource> {
        self.dx
            .render
            .resources
            .get(&h)
            .copied()
            .ok_or_else(|| format!("unknown resource {h:#x}"))
    }
    fn new_res(&mut self, k: Interface, v: Resource) -> Result<u32> {
        self.try_new_res(k, v)?
            .ok_or_else(|| "DirectX resource allocation failed".into())
    }

    // Games probe video memory by allocating textures until the API fails.
    // Keep guest allocation failure separate from invalid memory accesses.
    fn create_resource(&mut self, k: Interface, v: Resource, out: u32) -> Result<u32> {
        if out == 0 {
            return Ok(INVALID);
        }
        self.memory.write_u32(out, 0)?;
        let Some(id) = self.try_new_res(k, v)? else {
            return Ok(0x8876_017c); // D3DERR_OUTOFVIDEOMEMORY
        };
        self.memory.write_u32(out, id)?;
        Ok(0)
    }

    fn try_new_res(&mut self, k: Interface, mut v: Resource) -> Result<Option<u32>> {
        let size = if v.owner == 0 {
            v.allocation_size()?
        } else {
            0
        };
        let Some(h) = self.try_object(match (self.dx.render.api9, k) {
            (true, Texture) => Texture9,
            (true, Vertices) => Vertices9,
            (true, Indices) => Indices9,
            (true, Surface) => Surface9,
            _ => k,
        })?
        else {
            return Ok(None);
        };
        if v.owner == 0 {
            // Vertex buffers are targets of aligned SSE streaming stores.
            // Align the allocation itself so Lock offsets and Free keep the same base.
            let unit = if matches!(k, Vertices | Vertices9) {
                16
            } else {
                8
            };
            v.data = self
                .heap
                .alloc_aligned(&mut self.memory, size, true, unit)?;
            if v.data == 0 {
                self.release(h)?;
                return Ok(None);
            }
        } else {
            self.retain(v.owner)?;
        }
        v.dirty = true;
        self.dx.render.resources.insert(h, v);
        Ok(Some(h))
    }
    fn modified(&mut self, h: u32) -> Result<()> {
        let res = self.resource(h)?;
        let owner = if res.owner == 0 { h } else { res.owner };
        self.dx
            .render
            .resources
            .get_mut(&owner)
            .ok_or("missing owner")?
            .dirty = true;
        if owner == self.dx.render.back && self.dx.render.enabled {
            self.upload(owner)?;
            self.dx.render.commands.extend([6, owner]);
        }
        Ok(())
    }
    pub(super) fn upload(&mut self, h: u32) -> Result<()> {
        if h == 0 || !self.dx.render.enabled {
            return Ok(());
        }
        let v = self.resource(h)?;
        if !v.dirty {
            return Ok(());
        }
        for level in 0..v.levels() {
            let image = v.mip(level).ok_or("invalid texture level")?;
            self.upload_level(h, image)?;
        }
        self.dx.render.resources.get_mut(&h).unwrap().dirty = false;
        Ok(())
    }

    fn upload_level(&mut self, h: u32, v: Resource) -> Result<()> {
        let src = self.memory.bytes(v.data, (v.size * v.planes()) as usize)?;
        let cmd = &mut self.dx.render.commands;
        let signed = matches!(v.fmt, 60 | 63);
        if v.cube || v.depth > 0 || signed {
            let kind = if v.cube {
                3
            } else if v.depth > 0 {
                4
            } else {
                2
            };
            cmd.extend([
                20,
                h,
                kind | if signed { 0x100 } else { 0 },
                v.level,
                v.w,
                v.h,
                v.planes(),
            ]);
        } else if v.level == 0 {
            cmd.extend([4, h, v.w, v.h]);
        } else {
            cmd.extend([13, h, v.level, v.w, v.h]);
        }
        cmd.reserve((v.w * v.h * v.planes()) as usize);
        if is_dxt(v.fmt) {
            for plane in src.chunks_exact(v.size as usize) {
                cmd.extend(decode_dxt(v.fmt, v.w, v.h, plane));
            }
        } else {
            for px in src.chunks_exact(v.bpp as usize) {
                let rgba = match v.fmt {
                    20..=22 => [px[2], px[1], px[0], if v.fmt == 21 { px[3] } else { 255 }],
                    28 => [255, 255, 255, px[0]],
                    50 => [px[0], px[0], px[0], 255],
                    60 => [px[0], px[1], 0, 127],       // V8U8
                    63 => [px[0], px[1], px[2], px[3]], // Q8W8V8U8
                    fmt => {
                        let word = u16::from_le_bytes([px[0], px[1]]) as u32;
                        let channel =
                            |shift: u32, mask: u32| (((word >> shift) & mask) * 255 / mask) as u8;
                        match fmt {
                            23 => [channel(11, 31), channel(5, 63), channel(0, 31), 255],
                            24 | 25 => [
                                channel(10, 31),
                                channel(5, 31),
                                channel(0, 31),
                                if fmt == 25 { channel(15, 1) } else { 255 },
                            ],
                            26 | 30 => [
                                channel(8, 15),
                                channel(4, 15),
                                channel(0, 15),
                                if fmt == 26 { channel(12, 15) } else { 255 },
                            ],
                            _ => return Err(format!("unsupported texture format {fmt}")),
                        }
                    }
                };
                cmd.push(u32::from_le_bytes(rgba));
            }
        }
        Ok(())
    }
    pub(super) fn auto_depth_stencil(
        &mut self,
        w: u32,
        h: u32,
        format: u32,
        samples: u32,
    ) -> Result<Option<u32>> {
        let mut depth = Resource::image(w, h, format, 2, 0)?;
        depth.samples = samples;
        self.try_new_res(Surface9, depth)
    }

    pub(super) fn back_buffer(&mut self) -> Result<u32> {
        let r = &self.dx.render;
        if r.back != 0 {
            return Ok(r.back);
        }
        let mut res = Resource::image(r.width, r.height, r.format, 1, 0)?;
        res.samples = r.samples;
        let h = self.new_res(Surface, res)?;
        self.dx.render.back = h;
        Ok(h)
    }
    fn copy_rects(&mut self, src: u32, rptr: u32, count: u32, dst: u32, point: u32) -> Result<()> {
        let s = self.resource(src)?;
        let d = self.resource(dst)?;
        if is_dxt(s.fmt) || is_dxt(d.fmt) {
            if s.fmt != d.fmt || s.w != d.w || s.h != d.h || rptr != 0 || point != 0 {
                return Err("partial CopyRects on DXT unsupported".into());
            }
            let bytes = self.memory.bytes(s.data, s.size as usize)?.to_vec();
            self.memory.write(d.data, &bytes)?;
            return self.modified(dst);
        }
        if s.bpp != d.bpp || count > 4096 {
            return Err("invalid CopyRects format or count".into());
        }
        for i in 0..count.max(1) {
            let r = if rptr == 0 {
                s.rect()
            } else {
                Rect::read(&self.memory, rptr + i * 16)?
            };
            if r.empty() || r.intersection(s.rect()) != r {
                return Err("invalid CopyRects source".into());
            }
            let (x, y) = if point == 0 {
                (r.left, r.top)
            } else {
                (
                    self.memory.read_u32(point + i * 8)? as i32,
                    self.memory.read_u32(point + i * 8 + 4)? as i32,
                )
            };
            if x < 0 || y < 0 || x > d.w as i32 - r.w() || y > d.h as i32 - r.h() {
                return Err("invalid CopyRects destination".into());
            }
            for row in 0..r.h() {
                let bytes = self
                    .memory
                    .bytes(
                        s.offset(r.left, r.top + row),
                        r.w() as usize * s.bpp as usize,
                    )?
                    .to_vec();
                self.memory.write(d.offset(x, y + row), &bytes)?;
            }
        }
        self.modified(dst)
    }
}
pub(super) fn invoke(m: &mut Machine, kind: Interface, n: &str, a: &[u32]) -> Result<u32> {
    let h = a[0];
    match n {
        "CreateCubeTexture" | "CreateVolumeTexture" => {
            let cube = n == "CreateCubeTexture";
            let (w, height, depth, levels, usage, fmt, pool, out, shared) = if cube {
                (a[1], a[1], 0, a[2], a[3], a[4], a[5], a[6], a[7])
            } else {
                (a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9])
            };
            if out == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(out, 0)?;
            if shared != 0
                || usage & 0x403 != 0
                || !(d3d9::color(fmt) || d3d9::signed_normal(m, fmt, usage))
                || (!cube && is_dxt(fmt))
            {
                return Ok(0x8876086a);
            }
            let size = w.max(height).max(depth);
            if w == 0
                || height == 0
                || (!cube && depth == 0)
                || size > if cube { 2048 } else { 256 }
                || pool > 3
            {
                return Ok(INVALID);
            }
            let max = size.ilog2() + 1;
            if levels > max {
                return Ok(INVALID);
            }
            let v = Resource {
                cube,
                depth,
                levels: if levels == 0 { max } else { levels },
                ..Resource::image(w, height, fmt, usage, pool)?
            };
            return m.create_resource(if cube { CubeTexture9 } else { VolumeTexture9 }, v, out);
        }
        "CreateImageSurface"
        | "CreateOffscreenPlainSurface"
        | "CreateTexture"
        | "CreateRenderTarget"
        | "CreateDepthStencilSurface" => {
            let (k, fmt, usage, pool) = match n {
                "CreateTexture" => (Texture, a[5], a[4], a[6]),
                "CreateImageSurface" => (Surface, a[3], 0, 2),
                "CreateOffscreenPlainSurface" => (Surface, a[3], 0, a[4]),
                _ => (
                    Surface,
                    a[3],
                    if n == "CreateRenderTarget" { 1 } else { 2 },
                    0,
                ),
            };
            let mut v = Resource::image(a[1], a[2], fmt, usage, pool)?;
            if k == Texture && m.dx.render.api9 {
                let maximum = v.w.max(v.h).ilog2() + 1;
                if a[3] > maximum {
                    return Ok(INVALID);
                }
                v.levels = if a[3] == 0 { maximum } else { a[3] };
            }
            return m.create_resource(k, v, *a.last().unwrap());
        }
        "GetCubeMapSurface" | "GetVolumeLevel" => {
            let out = *a.last().unwrap();
            if out == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(out, 0)?;
            let cube = kind == CubeTexture9;
            let Some(mut v) = m.resource(h)?.mip(a[if cube { 2 } else { 1 }]) else {
                return Ok(INVALID);
            };
            if cube {
                let Some(face) = v.cube_face(a[1]) else {
                    return Ok(INVALID);
                };
                v = face;
            }
            let id = m.new_res(
                if cube { Surface9 } else { Volume9 },
                Resource {
                    owner: h,
                    levels: 1,
                    ..v
                },
            )?;
            m.memory.write_u32(out, id)?;
        }
        "GetContainer" => {
            let parent = m.resource(h)?.owner;
            if a[1] == 0 || a[2] == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[2], 0)?;
            if parent == 0
                || !m.dx.objects[&parent]
                    .kind
                    .supports(m.memory.bytes(a[1], 16)?)
            {
                return Ok(NO_INTERFACE);
            }
            return d3d9::give_ref(m, parent, a[2]);
        }
        "GetSurfaceLevel" => {
            if a[2] == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[2], 0)?;
            let Some(v) = m.resource(h)?.mip(a[1]) else {
                return Ok(INVALID);
            };
            let id = m.new_res(
                Surface,
                Resource {
                    owner: h,
                    levels: 1,
                    ..v
                },
            )?;
            m.memory.write_u32(a[2], id)?;
        }
        "GetLevelCount" => return Ok(m.resource(h)?.levels()),
        "GetLevelDesc" | "GetDesc" => {
            let Some(v) = m
                .resource(h)?
                .mip(if n == "GetLevelDesc" { a[1] } else { 0 })
            else {
                return Ok(INVALID);
            };
            let p = *a.last().unwrap();
            if p == 0 {
                return Ok(INVALID);
            }
            if v.depth > 0 {
                d3d::words(m, p, &[v.fmt, 2, v.usage, v.pool, v.w, v.h, v.depth])?;
            } else if v.w != 0 {
                let size = if m.dx.objects[&h].kind.dll() == "d3d9.dll" {
                    v.samples
                } else {
                    v.size
                };
                d3d::words(m, p, &[v.fmt, 1, v.usage, v.pool, size, 0, v.w, v.h])?;
            } else {
                let mut desc = vec![
                    v.fmt,
                    if kind == Vertices { 6 } else { 7 },
                    v.usage,
                    v.pool,
                    v.size,
                ];
                if kind == Vertices {
                    desc.push(v.fvf)
                }
                d3d::words(m, p, &desc)?;
            }
        }
        "LockRect" | "UnlockRect" => {
            let (level, j) = match kind {
                CubeTexture9 => (a[2], 3),
                Texture => (a[1], 2),
                _ => (0, 1),
            };
            let Some(mut v) = m.resource(h)?.mip(level) else {
                return Ok(INVALID);
            };
            if kind == CubeTexture9 {
                let Some(face) = v.cube_face(a[1]) else {
                    return Ok(INVALID);
                };
                v = face;
            }
            let key = v.lock_key(h);
            let locks = &mut m.dx.render.image_locks;
            if n == "UnlockRect" {
                if locks.get(&key) != Some(&h) {
                    return Ok(INVALID);
                }
                locks.remove(&key);
                m.modified(h)?;
            } else {
                if a[j] == 0 || v.samples != 0 || locks.contains_key(&key) {
                    return Ok(INVALID);
                }
                let r = if a[j + 1] != 0 {
                    Rect::read(&m.memory, a[j + 1])?
                } else {
                    v.rect()
                };
                if r.empty() || r.intersection(v.rect()) != r {
                    return Ok(INVALID);
                }
                if is_dxt(v.fmt)
                    && (r.left % 4 != 0
                        || r.top % 4 != 0
                        || (r.right != v.w as i32 && r.right % 4 != 0)
                        || (r.bottom != v.h as i32 && r.bottom % 4 != 0))
                {
                    return Ok(INVALID);
                }
                d3d::words(m, a[j], &[v.pitch(), v.offset(r.left, r.top)])?;
                m.dx.render.image_locks.insert(key, h);
            }
        }
        "LockBox" | "UnlockBox" => {
            let (level, j) = if kind == VolumeTexture9 {
                (a[1], 2)
            } else {
                (0, 1)
            };
            let Some(v) = m.resource(h)?.mip(level) else {
                return Ok(INVALID);
            };
            let key = v.lock_key(h);
            let locks = &mut m.dx.render.image_locks;
            if n == "UnlockBox" {
                if locks.get(&key) != Some(&h) {
                    return Ok(INVALID);
                }
                locks.remove(&key);
                m.modified(h)?;
            } else {
                if a[j] == 0 || locks.contains_key(&key) {
                    return Ok(INVALID);
                }
                let mut bounds = [0, 0, v.w, v.h, 0, v.depth];
                if a[j + 1] != 0 {
                    let raw = m.memory.bytes(a[j + 1], 24)?;
                    for (k, word) in bounds.iter_mut().zip(raw.as_chunks::<4>().0) {
                        *k = u32::from_le_bytes(*word);
                    }
                }
                let [l, t, r, b, front, back] = bounds;
                if l >= r || t >= b || front >= back || r > v.w || b > v.h || back > v.depth {
                    return Ok(INVALID);
                }
                let ptr = v.offset(l as i32, t as i32) + front * v.size;
                d3d::words(m, a[j], &[v.pitch(), v.size, ptr])?;
                m.dx.render.image_locks.insert(key, h);
            }
        }
        "Unlock" => {
            if !m.resource(h)?.locked {
                return Ok(INVALID);
            }
            m.dx.render.resources.get_mut(&h).unwrap().locked = false;
            m.modified(h)?;
        }
        "CreateVertexBuffer" | "CreateIndexBuffer" => {
            let vertex = n == "CreateVertexBuffer";
            let v = Resource {
                size: a[1],
                usage: a[2],
                fmt: if vertex { 100 } else { a[3] },
                fvf: a[3],
                pool: a[4],
                ..Resource::default()
            };
            return m.create_resource(if vertex { Vertices } else { Indices }, v, a[5]);
        }
        "Lock" => {
            let v = m.resource(h)?;
            if v.locked || a[1] > v.size || a[2] > v.size - a[1] {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[3], v.data + a[1])?;
            m.dx.render.resources.get_mut(&h).unwrap().locked = true;
        }
        "GetBackBuffer" => {
            let id = m.back_buffer()?;
            m.retain(id)?;
            m.memory.write_u32(*a.last().unwrap(), id)?;
        }
        "GetRenderTarget" => {
            let id = if m.dx.render.render_target != 0 {
                m.dx.render.render_target
            } else {
                m.back_buffer()?
            };
            m.retain(id)?;
            m.memory.write_u32(a[1], id)?;
        }
        "GetDepthStencilSurface" => {
            let id = m.dx.render.depth_stencil;
            if id != 0 {
                m.retain(id)?;
                m.memory.write_u32(a[1], id)?;
            } else {
                m.memory.write_u32(a[1], 0)?;
                return Ok(0x8876_0866); // D3DERR_NOTFOUND
            }
        }
        "SetRenderTarget" => {
            let rt = a[1];
            let ds = a[2];
            if rt != 0 {
                let res = m.resource(rt)?;
                let target_id = if res.owner != 0 { res.owner } else { rt };
                let is_back = target_id == m.dx.render.back;
                m.dx.render.render_target = rt;
                if m.dx.render.enabled {
                    m.dx.render.batch = None;
                    if is_back {
                        m.dx.render.commands.extend([8, 0, 0, 0]);
                    } else {
                        m.dx.render.commands.extend([8, target_id, res.w, res.h]);
                    }
                }
            }
            if ds != 0 {
                m.dx.render.depth_stencil = ds;
            }
        }
        "CopyRects" => m.copy_rects(a[1], a[2], a[3], a[4], a[5])?,
        "UpdateTexture" if m.dx.render.api9 => {
            if ![a[1], a[2]].iter().all(|h| {
                m.dx.objects
                    .get(h)
                    .is_some_and(|o| matches!(o.kind, Texture9 | CubeTexture9 | VolumeTexture9))
            }) {
                return Ok(INVALID);
            }
            let (src, dst) = (m.resource(a[1])?, m.resource(a[2])?);
            if src.levels() < dst.levels() || src.fmt != dst.fmt || a[1] == a[2] {
                return Ok(INVALID);
            }
            let Some(first) = src.mip(src.levels() - dst.levels()) else {
                return Ok(INVALID);
            };
            if (first.w, first.h, first.cube, first.depth) != (dst.w, dst.h, dst.cube, dst.depth)
                || m.dx
                    .render
                    .image_locks
                    .keys()
                    .any(|(h, _)| *h == a[1] || *h == a[2])
            {
                return Ok(INVALID);
            }
            let count = dst.allocation_size()? as usize;
            let data = m.memory.bytes(first.data, count)?.to_vec();
            m.memory.write(dst.data, &data)?;
            m.modified(a[2])?;
        }
        "UpdateTexture" => m.copy_rects(a[1], 0, 0, a[2], 0)?,
        "GetType" => {
            return Ok(match kind {
                Texture => 3,
                VolumeTexture9 => 4,
                CubeTexture9 => 5,
                Indices => 7,
                Vertices => 6,
                _ => 1,
            })
        }
        _ => return Err(format!("unimplemented {}::{n}", kind.name())),
    }
    Ok(0)
}

// D3D9's system-memory copy is synchronous. The canvas is bottom-up in
// WebGL, while texture targets already store D3D's first row at GL y=0.
pub(super) fn read_target(m: &mut Machine, src: u32, dst: u32) -> Result<u32> {
    let (s, d) = (m.resource(src)?, m.resource(dst)?);
    let busy = |id, v: Resource| m.dx.render.image_locks.contains_key(&v.lock_key(id));
    if s.usage & 1 == 0
        || s.pool != 0
        || s.samples != 0
        || s.level != 0
        || d.pool != 2
        || (s.w, s.h, s.fmt) != (d.w, d.h, d.fmt)
        || busy(src, s)
        || busy(dst, d)
    {
        return Ok(INVALID);
    }
    if !matches!(s.fmt, 21..=26) {
        return Ok(0x8876086a);
    }
    let id = if src == m.dx.render.back {
        0
    } else if s.owner != 0 {
        s.owner
    } else {
        src
    };
    if id != 0 {
        m.upload(id)?;
    }
    let Some(rgba) = m.dx.render.read_pixels(id, [0, 0, s.w, s.h]) else {
        return Ok(0x8876086a);
    };
    let dest = m.memory.bytes_mut(d.data, d.size as usize)?;
    for (y, row) in dest.chunks_exact_mut(d.pitch() as usize).enumerate() {
        let j = if id == 0 { s.h as usize - 1 - y } else { y };
        let first = j * s.w as usize;
        for (px, &[r, g, b, a]) in row
            .chunks_exact_mut(d.bpp as usize)
            .zip(&rgba.as_chunks::<4>().0[first..])
        {
            let v = match d.fmt {
                21 | 22 => {
                    px.copy_from_slice(&[b, g, r, if d.fmt == 22 { 255 } else { a }]);
                    continue;
                }
                23 => (r as u16 >> 3) << 11 | (g as u16 >> 2) << 5 | (b as u16 >> 3),
                24 | 25 => {
                    u16::from(d.fmt == 24 || a >= 128) << 15
                        | (r as u16 >> 3) << 10
                        | (g as u16 >> 3) << 5
                        | (b as u16 >> 3)
                }
                _ => {
                    (a as u16 >> 4) << 12
                        | (r as u16 >> 4) << 8
                        | (g as u16 >> 4) << 4
                        | (b as u16 >> 4)
                }
            };
            px.copy_from_slice(&v.to_le_bytes());
        }
    }
    m.modified(dst)?;
    Ok(0)
}

#[test]
fn texture_probe_runs_out_of_memory_without_leaking_or_disabling_page_checks() {
    let mut m = Machine::load(
        include_bytes!("../../../../web/public/hello.exe"),
        crate::Config {
            memory_size: 8 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    m.dx.render.api9 = true;
    let out = 0x16000;
    let small = Resource::image(128, 128, 21, 0, 0).unwrap();
    let huge = Resource::image(2048, 2048, 21, 0, 0).unwrap();
    assert_eq!(m.create_resource(Texture, small, out).unwrap(), 0);
    let first = m.memory.read_u32(out).unwrap();
    assert_ne!(first, 0);
    let before = (m.heap.available(), m.dx.objects.len());
    assert_eq!(m.create_resource(Texture, huge, out).unwrap(), 0x8876_017c);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    assert_eq!(m.create_resource(Texture, small, 0).unwrap(), INVALID);
    assert!(m.create_resource(Texture, small, 0x401000).is_err());
    assert_eq!((m.heap.available(), m.dx.objects.len()), before);
    assert_eq!(m.release(first).unwrap(), 0);
    assert_eq!(m.create_resource(Texture, small, out).unwrap(), 0);
    assert_eq!((m.heap.available(), m.dx.objects.len()), before);
}

#[test]
fn signed_normal_uploads_preserve_negative_components_and_face_order() {
    let mut m = Machine::load(
        include_bytes!("../../../../web/public/hello.exe"),
        crate::Config {
            memory_size: 8 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    m.enable_gpu();
    let p = 0x16000;
    for fmt in [60, 63] {
        for usage in [0, 0x20000, 0x20001] {
            let result = d3d9::invoke(
                &mut m,
                D3d9,
                "CheckDeviceFormat",
                &[0, 0, 1, 22, usage, 3, fmt],
            )
            .unwrap();
            assert_eq!(result == 0, usage & 1 == 0);
        }
    }
    m.memory.write_u32(p, 0x7f81).unwrap();
    m.upload_level(
        1,
        Resource {
            data: p,
            ..Resource::image(1, 1, 60, 0, 1).unwrap()
        },
    )
    .unwrap();
    assert_eq!(m.take_gpu(), [20, 1, 0x102, 0, 1, 1, 1, 0x7f007f81]);
    for face in 0..6 {
        m.memory.write_u32(p + face * 4, 0xff007f80 + face).unwrap();
    }
    m.upload_level(
        2,
        Resource {
            data: p,
            cube: true,
            ..Resource::image(1, 1, 63, 0, 1).unwrap()
        },
    )
    .unwrap();
    let commands = m.take_gpu();
    assert_eq!(&commands[..7], &[20, 2, 0x103, 0, 1, 1, 6]);
    for face in 0..6 {
        assert_eq!(commands[7 + face], 0xff007f80 + face as u32);
    }
}
