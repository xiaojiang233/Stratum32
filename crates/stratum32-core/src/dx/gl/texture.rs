use super::*;
pub(super) struct Texture {
    pub id: u32,
    pub levels: BTreeMap<u32, [u32; 2]>,
    params: [u32; 4],
}
impl Texture {
    pub fn sampling(&self) -> [u32; 4] {
        let wrap = |v| match v {
            0x2900 | 0x812f => 3,
            0x8370 => 2,
            _ => 1,
        };
        let [s, t, mag, min] = self.params;
        let mip = match min {
            0x2700 | 0x2701 => 1,
            0x2702 | 0x2703 => 2,
            _ => 0,
        };
        [wrap(s), wrap(t), 1 + (mag & 1), 1 + (min & 1) + (mip << 8)]
    }
}

pub(super) fn pixels(
    mem: &Memory,
    dim: [u32; 2],
    fmt: u32,
    ty: u32,
    ptr: u32,
    align: u32,
    row: u32,
) -> GlResult<Vec<u32>> {
    let [w, h] = dim;
    let bpp = match (fmt, ty) {
        (0x1906 | 0x1909, 0x1401) => 1,
        (0x190a, 0x1401) | (0x1907, 0x8363) => 2,
        (0x1907 | 0x80e0, 0x1401) => 3,
        (0x1908 | 0x80e1, 0x1401) => 4,
        _ => return Err(ENUM),
    };
    let count = (w * h) as usize;
    if ptr == 0 || count == 0 {
        return Ok(vec![0; count]);
    }
    let stride = if row == 0 { w } else { row }
        .checked_mul(bpp)
        .and_then(|x| x.checked_add(align - 1))
        .ok_or(VALUE)?
        & !(align - 1);
    let len = (h - 1)
        .checked_mul(stride)
        .and_then(|x| x.checked_add(w * bpp))
        .ok_or(VALUE)?;
    let src = mem.bytes(ptr, len as usize).map_err(|_| OP)?;
    let mut out = Vec::with_capacity(count);
    for y in 0..h {
        let data = &src[(y * stride) as usize..][..(w * bpp) as usize];
        for p in data.chunks_exact(bpp as usize) {
            let rgba = match fmt {
                0x1906 => [255, 255, 255, p[0]],
                0x1909 => [p[0], p[0], p[0], 255],
                0x190a => [p[0], p[0], p[0], p[1]],
                0x1907 if ty == 0x8363 => {
                    let v = u16::from_le_bytes([p[0], p[1]]);
                    [
                        ((v >> 11) * 255 / 31) as u8,
                        (((v >> 5) & 63) * 255 / 63) as u8,
                        ((v & 31) * 255 / 31) as u8,
                        255,
                    ]
                }
                0x1907 => [p[0], p[1], p[2], 255],
                0x80e0 => [p[2], p[1], p[0], 255],
                0x80e1 => [p[2], p[1], p[0], p[3]],
                _ => [p[0], p[1], p[2], p[3]],
            };
            out.push(u32::from_le_bytes(rgba));
        }
    }
    Ok(out)
}

impl Context {
    pub(super) fn read_pixels(&self, mem: &mut Memory, r: &mut Render, a: &[u32]) -> GlResult<()> {
        let (w, h, fmt, ty, p) = (a[2], a[3], a[4], a[5], a[6]);
        if w > 4096 || h > 4096 {
            return Err(VALUE);
        }
        let bytes = match (fmt, ty) {
            (0x1906, 0x1401) => 1,
            (0x1907 | 0x80e0, 0x1401) => 3,
            (0x1908 | 0x80e1, 0x1401) => 4,
            _ => return Err(ENUM),
        };
        if w == 0 || h == 0 {
            return Ok(());
        }
        let row = if self.pack_row == 0 { w } else { self.pack_row };
        let stride = row
            .checked_mul(bytes)
            .and_then(|s| s.checked_add(self.pack - 1))
            .ok_or(VALUE)?
            & !(self.pack - 1);
        let len = stride
            .checked_mul(h - 1)
            .and_then(|s| s.checked_add(w * bytes))
            .ok_or(VALUE)?;
        let out = mem.bytes_mut(p, len as usize).map_err(|_| OP)?;
        let data = r.read_pixels(0, [a[0], a[1], w, h]).ok_or(OP)?;
        for (j, src) in data.chunks_exact((w * 4) as usize).enumerate() {
            let dst = &mut out[j * stride as usize..][..(w * bytes) as usize];
            for (px, rgba) in dst
                .chunks_exact_mut(bytes as usize)
                .zip(src.as_chunks::<4>().0)
            {
                if fmt == 0x1906 {
                    px[0] = rgba[3];
                    continue;
                }
                px.copy_from_slice(&rgba[..bytes as usize]);
                if matches!(fmt, 0x80e0 | 0x80e1) {
                    px.swap(0, 2);
                }
            }
        }
        Ok(())
    }

    fn ensure_texture(&mut self, id: u32, seq: &mut u32) -> GlResult<&mut Texture> {
        if self.textures.len() >= 4096 && !self.textures.contains_key(&id) {
            return Err(OOM);
        }
        Ok(self.textures.entry(id).or_insert_with(|| {
            *seq += 1;
            Texture {
                id: 0x8000_0000 | *seq,
                levels: BTreeMap::new(),
                params: [0x2901, 0x2901, 0x2601, 0x2702],
            }
        }))
    }
    pub(super) fn texture(
        &mut self,
        mem: &mut Memory,
        r: &mut Render,
        seq: &mut u32,
        n: &str,
        a: &[u32],
        snapshot: Option<&[u32]>,
    ) -> GlResult<u32> {
        let id = self.bound[self.active];
        match n {
            "glIsTexture" => return Ok((a[0] != 0 && self.textures.contains_key(&a[0])) as u32),
            "glGenTextures" | "glDeleteTextures" => {
                if a[0] > 4096 {
                    return Err(VALUE);
                }
                let bytes = mem.bytes(a[1], a[0] as usize * 4).map_err(|_| OP)?;
                if n == "glGenTextures" {
                    let out = mem.bytes_mut(a[1], a[0] as usize * 4).map_err(|_| OP)?;
                    for dst in out.as_chunks_mut::<4>().0 {
                        while self.textures.contains_key(&self.next_tex) {
                            self.next_tex = self.next_tex.checked_add(1).ok_or(OOM)?;
                        }
                        dst.copy_from_slice(&self.next_tex.to_le_bytes());
                        self.next_tex = self.next_tex.checked_add(1).ok_or(OOM)?;
                    }
                } else {
                    for word in bytes.as_chunks::<4>().0 {
                        let key = u32::from_le_bytes(*word);
                        if key == 0 {
                            continue;
                        }
                        if let Some(t) = self.textures.remove(&key) {
                            for slot in &mut self.bound {
                                if *slot == key {
                                    *slot = 0
                                }
                            }
                            if r.enabled {
                                r.commands.extend([5, t.id]);
                            }
                        }
                    }
                }
            }
            "glPixelStorei" => match a[0] {
                0xcf5 | 0xd05 => {
                    if !matches!(a[1], 1 | 2 | 4 | 8) {
                        return Err(VALUE);
                    }
                    if a[0] == 0xcf5 {
                        self.unpack = a[1]
                    } else {
                        self.pack = a[1]
                    }
                }
                0xcf2 if a[1] <= i32::MAX as u32 => self.row_length = a[1],
                0xd02 if a[1] <= i32::MAX as u32 => self.pack_row = a[1],
                0xd02 | 0xcf2 => return Err(VALUE),
                _ => return Err(ENUM),
            },
            "glTexEnvf" | "glTexEnvi" | "glTexEnvfv" => {
                if a[0] != 0x2300 || a[1] != 0x2200 {
                    return Err(ENUM);
                }
                let mode = match n {
                    "glTexEnvi" => a[2],
                    "glTexEnvf" => f32::from_bits(a[2]) as u32,
                    _ => scalar(mem, a[2], FLOAT, 0, false)? as u32,
                };
                if !matches!(mode, 0x2100 | 0x2101 | 0x1e01 | 0x104) {
                    return Err(ENUM);
                }
                self.env[self.active] = mode;
            }
            _ if a[0] != TEX => return Err(ENUM),
            "glBindTexture" => {
                self.ensure_texture(a[1], seq)?;
                self.bound[self.active] = a[1];
            }
            "glTexImage2D" | "glTexSubImage2D" | "glCopyTexImage2D" | "glCopyTexSubImage2D" => {
                let sub = n.contains("SubImage");
                let copy = n.starts_with("glCopy");
                let (x, y) = if sub { (a[2], a[3]) } else { (0, 0) };
                let start = 3 + usize::from(sub) + 2 * usize::from(copy);
                let (level, w, h) = (a[1], a[start], a[start + 1]);
                if level > 12
                    || w > (4096 >> level)
                    || h > (4096 >> level)
                    || (!sub && a[start + 2] != 0)
                {
                    return Err(VALUE);
                }
                if sub {
                    let [tw, th] = *self
                        .textures
                        .get(&id)
                        .and_then(|t| t.levels.get(&level))
                        .ok_or(OP)?;
                    if x > tw || y > th || w > tw - x || h > th - y || (!copy && a[8] == 0) {
                        return Err(VALUE);
                    }
                }
                if r.commands.len().saturating_add((w * h) as usize) > 32 << 20 {
                    return Err(OOM);
                }
                let rgba = if let Some(values) = snapshot {
                    values.to_vec()
                } else if copy {
                    r.read_pixels(0, [a[start - 2], a[start - 1], w, h])
                        .ok_or(OP)?
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(u32::from_le_bytes)
                        .collect()
                } else {
                    pixels(mem, [w, h], a[6], a[7], a[8], self.unpack, self.row_length)?
                };
                let tex = self.ensure_texture(id, seq)?;
                if !sub {
                    tex.levels.insert(level, [w, h]);
                }
                if r.enabled {
                    if sub {
                        r.commands.extend([15, tex.id, level, x, y, w, h]);
                    } else {
                        let max = tex
                            .levels
                            .keys()
                            .copied()
                            .take_while(|&l| l <= 12)
                            .max()
                            .unwrap_or(0);
                        r.commands.extend([16, tex.id, level, max, w, h]);
                    }
                    r.commands.extend(rgba);
                }
            }
            _ => {
                let index = match a[1] {
                    0x2802 => 0,
                    0x2803 => 1,
                    0x2800 => 2,
                    0x2801 => 3,
                    _ => return Err(ENUM),
                };
                let t = self.ensure_texture(id, seq)?;
                let v = match n {
                    "glGetTexParameteriv" => {
                        mem.write_u32(a[2], t.params[index]).map_err(|_| OP)?;
                        return Ok(0);
                    }
                    "glTexParameterf" => f32::from_bits(a[2]) as u32,
                    "glTexParameterfv" => scalar(mem, a[2], FLOAT, 0, false)? as u32,
                    "glTexParameteriv" => mem.read_u32(a[2]).map_err(|_| OP)?,
                    _ => a[2],
                };
                if !match index {
                    0 | 1 => matches!(v, 0x2900 | 0x2901 | 0x812f | 0x8370),
                    2 => matches!(v, 0x2600 | 0x2601),
                    _ => matches!(v, 0x2600 | 0x2601 | 0x2700..=0x2703),
                } {
                    return Err(ENUM);
                }
                t.params[index] = v;
            }
        }
        Ok(0)
    }
}
