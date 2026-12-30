use crate::{memory::Memory, Result};
use font8x8::{UnicodeFonts, BASIC_FONTS, GREEK_FONTS, HIRAGANA_FONTS, LATIN_FONTS};

// RECT has exclusive right and bottom edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    pub fn read(mem: &Memory, addr: u32) -> Result<Self> {
        let bytes = mem.bytes(addr, 16)?;
        let field = |i: usize| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        Ok(Self::new(field(0), field(4), field(8), field(12)))
    }
    pub fn write(self, mem: &mut Memory, addr: u32) -> Result<()> {
        let bytes = mem.bytes_mut(addr, 16)?;
        for (dst, v) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
            self.left,
            self.top,
            self.right,
            self.bottom,
        ]) {
            dst.copy_from_slice(&v.to_le_bytes());
        }
        Ok(())
    }
    pub fn empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
    pub fn intersection(self, b: Self) -> Self {
        Self::new(
            self.left.max(b.left),
            self.top.max(b.top),
            self.right.min(b.right),
            self.bottom.min(b.bottom),
        )
    }
    pub fn union(self, b: Self) -> Self {
        Self::new(
            self.left.min(b.left),
            self.top.min(b.top),
            self.right.max(b.right),
            self.bottom.max(b.bottom),
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub width: i32,
    pub height: i32,
    pub top_down: bool,
    stride: usize,
    bpp: usize,
    bgr: bool,
    masks: Option<[u32; 3]>,
}
impl Layout {
    fn new(width: i32, height: i32, bpp: usize, bgr: bool) -> Result<Self> {
        if !(1..=4096).contains(&width)
            || !(1..=4096).contains(&height.unsigned_abs())
            || width as i64 * (height as i64).abs() > 8_388_608
        {
            return Err(format!("unsupported bitmap size {width} x {height}"));
        }
        Ok(Self {
            width,
            height: height.abs(),
            top_down: height < 0,
            stride: (width as usize * bpp + 3) & !3,
            bpp,
            bgr,
            masks: None,
        })
    }
    pub fn rgba_top_down(width: i32, height: i32) -> Result<Self> {
        Self::new(width, -height, 4, false)
    }
    pub fn dib(mem: &Memory, addr: u32) -> Result<Self> {
        mem.bytes(addr, 40)?;
        if mem.read_u32(addr)? < 40
            || mem.read_u16(addr + 12)? != 1
            || !matches!(mem.read_u32(addr + 16)?, 0 | 3)
        {
            return Err("expected BI_RGB or BI_BITFIELDS BITMAPINFOHEADER".into());
        }
        let bits = mem.read_u16(addr + 14)?;
        if !matches!(bits, 16 | 24 | 32) {
            return Err(format!("unsupported DIB bit depth {bits}"));
        }
        let mut layout = Self::new(
            mem.read_u32(addr + 4)? as i32,
            mem.read_u32(addr + 8)? as i32,
            bits as usize / 8,
            true,
        )?;
        if mem.read_u32(addr + 16)? == 3 {
            let masks = [
                mem.read_u32(addr + 40)?,
                mem.read_u32(addr + 44)?,
                mem.read_u32(addr + 48)?,
            ];
            if bits == 24
                || masks.iter().any(|&mask| {
                    mask == 0 || mask.count_ones() > 8 || mask.leading_zeros() < 32 - bits as u32
                })
            {
                return Err(format!("unsupported {bits}-bit DIB masks {masks:x?}"));
            }
            layout.masks = Some(masks);
        } else if bits == 16 {
            layout.masks = Some([0x7c00, 0x3e0, 0x1f]);
        }
        Ok(layout)
    }
    pub fn size(self) -> usize {
        self.stride * self.height as usize
    }
    pub fn bounds(self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    fn index(self, x: i32, y: i32) -> usize {
        let row = if self.top_down {
            y
        } else {
            self.height - 1 - y
        };
        row as usize * self.stride + x as usize * self.bpp
    }
    fn color(self, bytes: &[u8], x: i32, y: i32) -> u32 {
        let i = self.index(x, y);
        if let Some(masks) = self.masks {
            let mut raw = [0; 4];
            raw[..self.bpp].copy_from_slice(&bytes[i..i + self.bpp]);
            let v = u32::from_le_bytes(raw);
            let [r, g, b] = masks.map(|mask| {
                let s = mask.trailing_zeros();
                (((v & mask) >> s) * 255 / (mask >> s)) as u8
            });
            return u32::from_le_bytes([r, g, b, 0]);
        }
        let (a, b, c) = (bytes[i], bytes[i + 1], bytes[i + 2]);
        u32::from_le_bytes(if self.bgr { [c, b, a, 0] } else { [a, b, c, 0] })
    }
}

pub(crate) enum Storage {
    Host(Vec<u8>),
    Guest(u32),
}
pub(crate) struct Bitmap {
    pub layout: Layout,
    pub data: Storage,
    pub dirty: Option<Rect>,
}
impl Bitmap {
    pub fn host(w: i32, h: i32) -> Result<Self> {
        let layout = Layout::new(
            w,
            h.checked_neg()
                .filter(|&n| n < 0)
                .ok_or("invalid bitmap height")?,
            4,
            false,
        )?;
        let mut data = vec![0; layout.size()];
        for alpha in data.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        Ok(Self {
            layout,
            data: Storage::Host(data),
            dirty: Some(layout.bounds()),
        })
    }
    pub fn host_transparent(w: i32, h: i32) -> Result<Self> {
        let layout = Layout::new(
            w,
            h.checked_neg()
                .filter(|&n| n < 0)
                .ok_or("invalid bitmap height")?,
            4,
            false,
        )?;
        Ok(Self {
            layout,
            data: Storage::Host(vec![0; layout.size()]),
            dirty: Some(layout.bounds()),
        })
    }
    pub fn snapshot(&self, mem: &Memory) -> Result<Vec<u8>> {
        match &self.data {
            Storage::Host(data) => Ok(data.clone()),
            Storage::Guest(p) => Ok(mem.bytes(*p, self.layout.size())?.to_vec()),
        }
    }
    pub fn painter<'a>(
        &'a mut self,
        mem: &'a mut Memory,
        clip: Option<Rect>,
    ) -> Result<Painter<'a>> {
        let pixels = match &mut self.data {
            Storage::Host(data) => data.as_mut_slice(),
            Storage::Guest(p) => mem.bytes_mut(*p, self.layout.size())?,
        };
        let bounds = self.layout.bounds();
        Ok(Painter {
            pixels,
            layout: self.layout,
            clip: clip.map_or(bounds, |c| c.intersection(bounds)),
            dirty: &mut self.dirty,
        })
    }
}

pub(crate) struct Painter<'a> {
    pixels: &'a mut [u8],
    layout: Layout,
    clip: Rect,
    dirty: &'a mut Option<Rect>,
}

impl Painter<'_> {
    pub fn glyphs(&mut self, r: Rect, alpha: &[u8], color: u32, bg: Option<u32>) {
        let area = r.intersection(self.clip);
        if area.empty() {
            return;
        }
        self.damage(area);
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let a = alpha[((y - r.top) * r.w() + x - r.left) as usize] as u32;
                if a == 0 && bg.is_none() {
                    continue;
                }
                let base = bg.unwrap_or_else(|| self.layout.color(self.pixels, x, y));
                let mut out = 0;
                for k in [0, 8, 16] {
                    out |= ((((color >> k) & 255) * a + ((base >> k) & 255) * (255 - a) + 127)
                        / 255)
                        << k;
                }
                self.set(x, y, out)
            }
        }
    }
    pub fn clipped(&mut self, r: Rect, draw: impl FnOnce(&mut Self)) {
        let old = self.clip;
        self.clip = old.intersection(r);
        draw(self);
        self.clip = old;
    }

    pub fn client_rgba(&mut self, r: Rect, width: usize, pixels: &[u8]) {
        let area = r.intersection(self.clip);
        if area.empty() {
            return;
        }
        self.damage(area);
        let len = (area.right - area.left) as usize * 4;
        for y in area.top..area.bottom {
            let start = self.layout.index(area.left, y);
            let src = ((y - r.top) as usize * width + (area.left - r.left) as usize) * 4;
            self.pixels[start..start + len].copy_from_slice(&pixels[src..src + len]);
        }
    }
    pub fn client_rgba_alpha(&mut self, r: Rect, width: usize, pixels: &[u8]) {
        let area = r.intersection(self.clip);
        if area.empty() {
            return;
        }
        self.damage(area);
        for y in area.top..area.bottom {
            let row_dst = self.layout.index(area.left, y);
            let row_src = ((y - r.top) as usize * width + (area.left - r.left) as usize) * 4;
            let count = (area.right - area.left) as usize;
            for x in 0..count {
                let s = row_src + x * 4;
                if pixels[s + 3] != 0 {
                    let d = row_dst + x * 4;
                    self.pixels[d..d + 4].copy_from_slice(&pixels[s..s + 4]);
                }
            }
        }
    }
    fn damage(&mut self, r: Rect) {
        if !r.empty() {
            *self.dirty = Some(self.dirty.map_or(r, |d| d.union(r)));
        }
    }
    fn set(&mut self, x: i32, y: i32, color: u32) {
        let i = self.layout.index(x, y);
        let [r, g, b, _] = color.to_le_bytes();
        if let Some(masks) = self.layout.masks {
            let mut raw = 0;
            for (mask, c) in masks.into_iter().zip([r, g, b]) {
                let s = mask.trailing_zeros();
                raw |= ((c as u32 * (mask >> s) + 127) / 255) << s;
            }
            let n = self.layout.bpp;
            self.pixels[i..i + n].copy_from_slice(&raw.to_le_bytes()[..n]);
            return;
        }
        let rgb = if self.layout.bgr {
            [b, g, r]
        } else {
            [r, g, b]
        };
        self.pixels[i..i + 3].copy_from_slice(&rgb);
        if self.layout.bpp == 4 {
            self.pixels[i + 3] = if self.layout.bgr { 0 } else { 255 };
        }
    }
    pub fn fill(&mut self, r: Rect, c: u32) {
        let r = r.intersection(self.clip);
        if r.empty() {
            return;
        }
        self.damage(r);
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                self.set(x, y, c);
            }
        }
    }
    pub fn rectangle(&mut self, r: Rect, brush: Option<u32>, pen: Option<u32>, width: i32) {
        if r.empty() {
            return;
        }
        if let Some(c) = brush {
            self.fill(r, c);
        }
        if let Some(c) = pen {
            let Rect {
                left: x,
                top: y,
                right: u,
                bottom: v,
            } = r;
            self.fill(Rect::new(x, y, u, v.min(y.saturating_add(width))), c);
            self.fill(Rect::new(x, y.max(v.saturating_sub(width)), u, v), c);
            self.fill(Rect::new(x, y, u.min(x.saturating_add(width)), v), c);
            self.fill(Rect::new(x.max(u.saturating_sub(width)), y, u, v), c);
        }
    }
    pub fn ellipse(&mut self, r: Rect, brush: Option<u32>, pen: Option<u32>, width: i32) {
        let vis = r.intersection(self.clip);
        if vis.empty() || r.w() <= 0 || r.h() <= 0 {
            return;
        }
        self.damage(vis);
        let cx = (r.left as f64 + r.right as f64) * 0.5;
        let cy = (r.top as f64 + r.bottom as f64) * 0.5;
        let rx = (r.w() as f64 * 0.5).max(0.5);
        let ry = (r.h() as f64 * 0.5).max(0.5);
        let w = width.max(1) as f64;
        let irx = (rx - w).max(0.0);
        let iry = (ry - w).max(0.0);
        for y in vis.top..vis.bottom {
            let dy = (y as f64 + 0.5) - cy;
            for x in vis.left..vis.right {
                let dx = (x as f64 + 0.5) - cx;
                let outer = (dx * dx) / (rx * rx) + (dy * dy) / (ry * ry);
                if outer > 1.0 {
                    continue;
                }
                let inner = if irx > 0.0 && iry > 0.0 {
                    (dx * dx) / (irx * irx) + (dy * dy) / (iry * iry)
                } else {
                    2.0
                };
                if inner > 1.0 {
                    if let Some(c) = pen.or(brush) {
                        self.set(x, y, c);
                    }
                } else if let Some(c) = brush {
                    self.set(x, y, c);
                }
            }
        }
    }
    pub fn line(&mut self, from: (i32, i32), to: (i32, i32), c: u32, width: i32) -> Result<()> {
        let (mut x, mut y) = from;
        let (u, v) = to;
        if x.abs_diff(u).max(y.abs_diff(v)) > 32768 {
            return Err("line too long".into());
        }
        let (dx, dy) = ((u - x).abs(), -(v - y).abs());
        let (sx, sy) = ((u - x).signum(), (v - y).signum());
        let mut err = dx + dy;
        while (x, y) != to {
            let left = x.saturating_sub(width / 2);
            let top = y.saturating_sub(width / 2);
            self.fill(
                Rect::new(
                    left,
                    top,
                    left.saturating_add(width),
                    top.saturating_add(width),
                ),
                c,
            );
            let d = 2 * err;
            if d >= dy {
                err += dy;
                x += sx;
            }
            if d <= dx {
                err += dx;
                y += sy;
            }
        }
        Ok(())
    }
    pub fn text(&mut self, mut x: i32, y: i32, text: &str, color: u32, bg: Option<u32>) {
        // One fixed 8 x 16 cell per code point. TextOut counts do not require a trailing NUL.
        for ch in text.chars() {
            if x >= self.clip.right {
                break;
            }
            let next = x.saturating_add(8);
            if let Some(c) = bg {
                self.fill(Rect::new(x, y, next, y.saturating_add(16)), c);
            }
            let glyph = BASIC_FONTS
                .get(ch)
                .or_else(|| LATIN_FONTS.get(ch))
                .or_else(|| GREEK_FONTS.get(ch))
                .or_else(|| HIRAGANA_FONTS.get(ch))
                .unwrap_or([0x7e, 0x42, 0x42, 0x42, 0x42, 0x42, 0x7e, 0]);
            for (row, bits) in glyph.into_iter().enumerate() {
                for col in 0..8 {
                    if bits & (1 << col) != 0 {
                        let (u, v) = (x.saturating_add(col), y.saturating_add(row as i32 * 2));
                        self.fill(
                            Rect::new(u, v, u.saturating_add(1), v.saturating_add(2)),
                            color,
                        );
                    }
                }
            }
            x = next;
        }
    }
    pub fn blit(
        &mut self,
        dst: [i32; 4],
        src: [i32; 4],
        layout: Layout,
        bytes: &[u8],
    ) -> Result<()> {
        let [x, y, w, h] = dst;
        let [sx, sy, sw, sh] = src;
        if [w, h, sw, sh].iter().any(|&n| n <= 0) {
            return Err("expected positive blit extents".into());
        }
        let r = Rect::new(x, y, x.saturating_add(w), y.saturating_add(h)).intersection(self.clip);
        self.damage(r);
        for dy in r.top..r.bottom {
            let v = sy as i64 + (dy as i64 - y as i64) * sh as i64 / h as i64;
            if !(0..layout.height as i64).contains(&v) {
                continue;
            }
            for dx in r.left..r.right {
                let u = sx as i64 + (dx as i64 - x as i64) * sw as i64 / w as i64;
                if (0..layout.width as i64).contains(&u) {
                    self.set(dx, dy, layout.color(bytes, u as i32, v as i32));
                }
            }
        }
        Ok(())
    }
}
