mod pixels;
use crate::{classic::theme, memory::Memory, Result};
pub(crate) use pixels::Painter;
pub(crate) use pixels::Rect;
pub(crate) use pixels::{Bitmap, Layout, Storage};
use std::collections::BTreeMap;

const STOCK: u32 = 0x4000_0000;
const DEFAULT_BITMAP: u32 = STOCK + 32;
pub(crate) const WHITE_BRUSH: u32 = STOCK;
const BLACK_PEN: u32 = STOCK + 7;

pub(crate) enum Object {
    Brush(Option<u32>),
    Pen(Option<u32>, i32),
    Bitmap(Bitmap),
    Font([u8; 60]), // LOGFONTA
}

#[derive(Clone, Copy)]
pub(crate) struct Dc {
    pub bitmap: u32, // zero targets a window surface
    pub hwnd: u32,   // zero targets the primary window
    pub brush: u32,
    pub pen: u32,
    pub font: u32,
    pub text: u32,
    pub background: u32,
    pub mode: u32,
    pub text_align: u32,
    pub pos: (i32, i32),
    pub win_org: (i32, i32),
    pub vp_org: (i32, i32),
    pub clip: Option<Rect>,
}

type Rasterizer = fn(&str, u32, bool) -> Vec<u8>;
pub(crate) struct Graphics {
    pub rasterize: Option<Rasterizer>,
    pub fonts: BTreeMap<(String, u32), (fontdue::Font, u32)>,
    next: u32,
    pub dcs: BTreeMap<u32, Dc>,
    pub dc_stack: BTreeMap<u32, Vec<Dc>>,
    objects: BTreeMap<u32, Object>,
    pub front: Option<Bitmap>,
    pub surfaces: BTreeMap<u32, Bitmap>, // secondary top-level window surfaces
    pub palettes: BTreeMap<u32, Vec<[u8; 4]>>,
    pub selected_palette: BTreeMap<u32, u32>,
}

impl Default for Graphics {
    fn default() -> Self {
        let mut objects = BTreeMap::new();
        for (idx, color) in [
            Some(theme::WHITE),
            Some(theme::SILVER),
            Some(theme::SHADOW),
            Some(theme::DARK),
            Some(theme::BLACK),
            None,
        ]
        .into_iter()
        .enumerate()
        {
            objects.insert(STOCK + idx as u32, Object::Brush(color));
        }
        for (idx, color) in [Some(theme::WHITE), Some(theme::BLACK), None]
            .into_iter()
            .enumerate()
        {
            objects.insert(STOCK + 6 + idx as u32, Object::Pen(color, 1));
        }
        for idx in [10, 11, 12, 13, 14, 16, 17] {
            let mut font = [0; 60];
            font[0] = 13;
            font[16..20].copy_from_slice(&400u32.to_le_bytes());
            font[28..34].copy_from_slice(b"System");
            objects.insert(STOCK + idx, Object::Font(font));
        }
        objects.insert(DEFAULT_BITMAP, Object::Bitmap(Bitmap::host(1, 1).unwrap()));
        Self {
            rasterize: None,
            fonts: BTreeMap::new(),
            next: 0x41000000,
            dcs: BTreeMap::new(),
            dc_stack: BTreeMap::new(),
            objects,
            front: None,
            surfaces: BTreeMap::new(),
            palettes: BTreeMap::new(),
            selected_palette: BTreeMap::new(),
        }
    }
}

impl crate::Machine {
    /// Optional host font coverage for a LOGFONT selected into a DC.
    /// Returns tightly packed rows of alpha samples, one byte per pixel.
    pub fn set_font_renderer(&mut self, render: fn(&str, u32, bool) -> Vec<u8>) {
        self.graphics.rasterize = Some(render);
    }
}
impl Graphics {
    pub fn framebuffer(&self) -> Option<(u32, u32, &[u8])> {
        let bmp = self.front.as_ref()?;
        let Storage::Host(data) = &bmp.data else {
            return None;
        };
        Some((bmp.layout.width as u32, bmp.layout.height as u32, data))
    }
    pub fn take_dirty(&mut self) -> Option<[u32; 4]> {
        let r = self.front.as_mut()?.dirty.take()?;
        Some([
            r.left as u32,
            r.top as u32,
            (r.right - r.left) as u32,
            (r.bottom - r.top) as u32,
        ])
    }
    fn handle(&mut self) -> Result<u32> {
        if self.objects.len() + self.dcs.len() >= 10000 {
            return Err("GDI handle limit reached".into());
        }
        let h = self.next;
        self.next = self.next.checked_add(1).ok_or("GDI handles exhausted")?;
        Ok(h)
    }
    pub fn create(&mut self, obj: Object) -> Result<u32> {
        let handle = self.handle()?;
        if let Object::Bitmap(bmp) = &obj {
            let bytes: usize = self
                .objects
                .values()
                .filter_map(|o| match o {
                    Object::Bitmap(b) => Some(b.layout.size()),
                    _ => None,
                })
                .sum();
            if bytes + bmp.layout.size() > 96 * 1024 * 1024 {
                return Err("bitmap memory limit reached".into());
            }
        }
        self.objects.insert(handle, obj);
        Ok(handle)
    }
    pub fn stock(&self, n: u32) -> Result<u32> {
        if n <= 19 && self.objects.contains_key(&(STOCK + n)) {
            Ok(STOCK + n)
        } else {
            Err(format!("unsupported stock object {n}"))
        }
    }
    pub fn create_dc(&mut self, compatible: bool, clip: Option<Rect>) -> Result<u32> {
        self.create_dc_for(compatible, 0, clip)
    }
    pub fn create_dc_for(
        &mut self,
        compatible: bool,
        hwnd: u32,
        clip: Option<Rect>,
    ) -> Result<u32> {
        let h = self.handle()?;
        self.dcs.insert(
            h,
            Dc {
                bitmap: if compatible { DEFAULT_BITMAP } else { 0 },
                hwnd,
                brush: WHITE_BRUSH,
                pen: BLACK_PEN,
                font: STOCK + 13,
                text: theme::BLACK,
                background: theme::WHITE,
                mode: 2,
                text_align: 0,
                pos: (0, 0),
                win_org: (0, 0),
                vp_org: (0, 0),
                clip,
            },
        );
        Ok(h)
    }
    pub fn dc(&self, h: u32) -> Result<Dc> {
        self.dcs
            .get(&h)
            .copied()
            .ok_or_else(|| format!("unknown HDC {h:#x}"))
    }
    pub fn release(&mut self, h: u32, memory_dc: bool) -> bool {
        if self
            .dcs
            .get(&h)
            .is_some_and(|d| (d.bitmap != 0) == memory_dc)
        {
            self.dcs.remove(&h);
            true
        } else {
            false
        }
    }
    pub fn select(&mut self, h: u32, obj: u32) -> Result<u32> {
        let dc = self.dcs.get_mut(&h).ok_or("invalid HDC")?;
        let slot = match self.objects.get(&obj) {
            Some(Object::Brush(_)) => &mut dc.brush,
            Some(Object::Pen(..)) => &mut dc.pen,
            Some(Object::Font(_)) => &mut dc.font,
            Some(Object::Bitmap(_)) if dc.bitmap != 0 => &mut dc.bitmap,
            _ => return Ok(0),
        };
        Ok(std::mem::replace(slot, obj))
    }
    pub fn private_face(&self, id: u32) -> Option<(&fontdue::Font, u32)> {
        if self.fonts.is_empty() {
            return None;
        }
        let log = self.font(id)?;
        let height = i32::from_le_bytes(log[..4].try_into().unwrap())
            .unsigned_abs()
            .clamp(1, 256);
        let face = log[28..].split(|&b| b == 0).next()?;
        let name = encoding_rs::SHIFT_JIS.decode(face).0;
        let font = self.fonts.values().find_map(|(font, _)| {
            let full = font.name()?;
            (full.eq_ignore_ascii_case(&name)
                || full
                    .trim_end_matches(" Regular")
                    .eq_ignore_ascii_case(&name))
            .then_some(font)
        })?;
        Some((font, height))
    }

    pub fn font(&self, h: u32) -> Option<&[u8; 60]> {
        if let Some(Object::Font(data)) = self.objects.get(&h) {
            Some(data)
        } else {
            None
        }
    }
    pub fn bitmap(&self, h: u32) -> Option<&Bitmap> {
        if let Some(Object::Bitmap(bmp)) = self.objects.get(&h) {
            Some(bmp)
        } else {
            None
        }
    }
    pub fn delete(&mut self, h: u32) -> Option<Object> {
        if h < 0x41000000
            || self
                .dcs
                .values()
                .any(|d| [d.brush, d.bitmap, d.pen, d.font].contains(&h))
        {
            return None;
        }
        self.objects.remove(&h)
    }
    pub fn brush(&self, h: u32) -> Result<Option<u32>> {
        if (1..=31).contains(&h) {
            return Ok(Some(theme::system_color(h - 1)?));
        }
        match self.objects.get(&h) {
            Some(Object::Brush(c)) => Ok(*c),
            _ => Err(format!("invalid brush {h:#x}")),
        }
    }
    pub fn pen(&self, h: u32) -> Result<(Option<u32>, i32)> {
        match self.objects.get(&h) {
            Some(Object::Pen(c, w)) => Ok((*c, *w)),
            _ => Err(format!("invalid pen {h:#x}")),
        }
    }
    pub fn paint<'a>(&'a mut self, mem: &'a mut Memory, hdc: u32) -> Result<Painter<'a>> {
        let d = self.dc(hdc)?;
        let target = if d.bitmap == 0 {
            if d.hwnd != 0 {
                self.surfaces
                    .get_mut(&d.hwnd)
                    .ok_or("no secondary window surface")?
            } else {
                self.front.as_mut().ok_or("no client surface")?
            }
        } else if let Some(Object::Bitmap(b)) = self.objects.get_mut(&d.bitmap) {
            b
        } else {
            return Err("missing bitmap".into());
        };
        target.painter(mem, d.clip)
    }
    pub fn fill_rect(&mut self, mem: &mut Memory, hdc: u32, rect: Rect, brush: u32) -> Result<u32> {
        if let Some(c) = self.brush(brush)? {
            self.paint(mem, hdc)?.fill(rect, c);
        }
        Ok(1)
    }
    pub fn snapshot(&self, mem: &Memory, hdc: u32) -> Result<(Layout, Vec<u8>)> {
        let d = self.dc(hdc)?;
        let b = if d.bitmap == 0 {
            if d.hwnd != 0 {
                self.surfaces
                    .get(&d.hwnd)
                    .ok_or("no secondary window surface")?
            } else {
                self.front.as_ref().ok_or("no client surface")?
            }
        } else if let Some(Object::Bitmap(b)) = self.objects.get(&d.bitmap) {
            b
        } else {
            return Err("invalid bitmap".into());
        };
        Ok((b.layout, b.snapshot(mem)?))
    }
}
