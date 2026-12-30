//! Minimal DirectDraw 7 COM implementation backed by the guest heap and software framebuffer.
use super::*;
use crate::{
    bridge::{Abi, Action, Call, InvokeOutcome},
    cpu::ESP,
    display::Mode,
    gdi::{Bitmap, Rect, Storage},
    State, Yield,
};

const DDSCL_FULLSCREEN: u32 = 0x1;
const DDSCL_EXCLUSIVE: u32 = 0x10;
const DD_OK: u32 = 0;
const DDERR_INVALIDPARAMS: u32 = 0x8007_0057;
const DDERR_SURFACEBUSY: u32 = 0x8876_01ae;
const DDERR_NOTFOUND: u32 = 0x8876_00ff;

const DDSD_HEIGHT: u32 = 0x2;
const DDSD_WIDTH: u32 = 0x4;
const DDSD_PITCH: u32 = 0x8;
const DDSD_BACKBUFFERCOUNT: u32 = 0x20;
const DDSD_LPSURFACE: u32 = 0x800;
const DDSD_PIXELFORMAT: u32 = 0x1000;
const DDSD_CAPS: u32 = 0x1;

const DDSCAPS_BACKBUFFER: u32 = 0x4;
const DDSCAPS_COMPLEX: u32 = 0x8;
const DDSCAPS_FLIP: u32 = 0x10;
const DDSCAPS_PRIMARYSURFACE: u32 = 0x200;

const DDBLT_COLORFILL: u32 = 0x400;
const DDBLT_KEYSRC: u32 = 0x8000;
const DDBLTFAST_SRCCOLORKEY: u32 = 0x1;

#[derive(Clone, Default)]
pub(super) struct DdSurface {
    pub w: u32,
    pub h: u32,
    pub bpp: u32, // 8, 16, 24, 32
    pub pitch: u32,
    pub data: u32,
    pub caps: u32,
    pub locked: bool,
    pub locked_rect: Option<Rect>,
    pub attached: u32,
    pub palette: u32,
    pub clipper: u32,
    pub src_key: Option<(u32, u32)>,
    pub temp_dc: Option<(u32, u32)>, // (hdc, hbmp)
}

pub(super) struct DDrawState {
    pub surfaces: BTreeMap<u32, DdSurface>,
    pub palettes: BTreeMap<u32, Vec<u32>>,
    pub clippers: BTreeMap<u32, u32>,
    coop_hwnd: u32,
    // Window placement before an exclusive fullscreen mode switch.
    saved_popup: Option<Rect>,
    enumerations: BTreeMap<u32, Enumeration>,
    exclusive: bool,
    presented: u32,
    pub ddraw_obj: u32,
    pub uniqueness: u32,
}

impl Default for DDrawState {
    fn default() -> Self {
        Self {
            surfaces: BTreeMap::new(),
            palettes: BTreeMap::new(),
            clippers: BTreeMap::new(),
            coop_hwnd: 0,
            saved_popup: None,
            enumerations: BTreeMap::new(),
            exclusive: false,
            presented: 0,
            ddraw_obj: 0,
            uniqueness: 1,
        }
    }
}

fn write_pixel_format(m: &mut Machine, p: u32, bpp: u32) -> Result<()> {
    m.memory.bytes_mut(p, 32)?.fill(0);
    m.memory.write_u32(p, 32)?;
    let (flags, r, g, b) = match bpp {
        8 => (0x20, 0, 0, 0), // DDPF_PALETTEINDEXED8
        16 => (0x40, 0xf800, 0x07e0, 0x001f),
        24 => (0x40, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff),
        _ => (0x40, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff),
    };
    m.memory.write_u32(p + 4, flags)?;
    m.memory.write_u32(p + 12, bpp)?;
    m.memory.write_u32(p + 16, r)?;
    m.memory.write_u32(p + 20, g)?;
    m.memory.write_u32(p + 24, b)?;
    Ok(())
}

fn write_surface_desc(m: &mut Machine, p: u32, s: &DdSurface, include_ptr: bool) -> Result<()> {
    let req = m.memory.read_u32(p)?;
    let size = if req == 108 { 108 } else { 124 };
    m.memory.bytes_mut(p, size as usize)?.fill(0);
    m.memory.write_u32(p, size)?;
    let mut flags = DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PITCH | DDSD_PIXELFORMAT;
    if include_ptr {
        flags |= DDSD_LPSURFACE;
    }
    m.memory.write_u32(p + 4, flags)?;
    m.memory.write_u32(p + 8, s.h)?;
    m.memory.write_u32(p + 12, s.w)?;
    m.memory.write_u32(p + 16, s.pitch)?;
    if include_ptr {
        m.memory.write_u32(p + 36, s.data)?;
    }
    write_pixel_format(m, p + 72, s.bpp)?;
    m.memory.write_u32(p + 104, s.caps)?;
    Ok(())
}

const DDSD_REFRESHRATE: u32 = 0x40000;

fn write_mode(m: &mut Machine, p: u32, mode: Mode) -> Result<()> {
    let surface = self::DdSurface {
        w: mode.w,
        h: mode.h,
        bpp: mode.bpp,
        pitch: mode.w * (mode.bpp / 8),
        ..Default::default()
    };
    write_surface_desc(m, p, &surface, false)?;
    let flags = m.memory.read_u32(p + 4)?;
    m.memory.write_u32(p + 4, flags | DDSD_REFRESHRATE)?;
    m.memory.write_u32(p + 24, 60)
}

struct Enumeration {
    desc: u32,
    size: u32,
    remaining: std::vec::IntoIter<Mode>,
}

pub(super) fn enumerate(m: &mut Machine, name: &str, a: &[u32]) -> Result<Action> {
    let Some(object) = m.dx.objects.get(&a[0]) else {
        return Ok(Action::Return(DDERR_INVALIDPARAMS));
    };
    if !name.starts_with(&format!("{}::", object.kind.name())) || a[4] == 0 {
        return Ok(Action::Return(DDERR_INVALIDPARAMS));
    }
    let size = if object.kind == Draw1 { 108 } else { 124 };
    let filter = a[2];
    let mut modes: Vec<_> = [32, 16, 8, 24]
        .into_iter()
        .flat_map(|bpp| m.display.sizes().map(move |(w, h)| Mode { w, h, bpp }))
        .collect();
    if filter != 0 {
        if m.memory.read_u32(filter)? != size {
            return Ok(Action::Return(DDERR_INVALIDPARAMS));
        }
        m.memory.bytes(filter, size as usize)?;
        let flags = m.memory.read_u32(filter + 4)?;
        let (w, h, bpp, hz) = (
            m.memory.read_u32(filter + 12)?,
            m.memory.read_u32(filter + 8)?,
            m.memory.read_u32(filter + 84)?,
            m.memory.read_u32(filter + 24)?,
        );
        modes.retain(|mode| {
            (flags & DDSD_WIDTH == 0 || mode.w == w)
                && (flags & DDSD_HEIGHT == 0 || mode.h == h)
                && (flags & DDSD_PIXELFORMAT == 0 || mode.bpp == bpp)
                && (flags & DDSD_REFRESHRATE == 0 || hz == 60)
        });
    }
    let mut remaining = modes.into_iter();
    let Some(first) = remaining.next() else {
        return Ok(Action::Return(DD_OK));
    };
    let desc = m.allocate(size)?;
    m.memory.write_u32(desc, size)?;
    write_mode(m, desc, first)?;
    // Callback return restores the caller's ESP. Each nested (or suspended)
    // call owns a separate cursor, independent of changes to the guest desc.
    m.dx.ddraw.enumerations.insert(
        m.cpu.regs[ESP],
        Enumeration {
            desc,
            size,
            remaining,
        },
    );
    Ok(Action::Invoke {
        addr: a[4],
        args: vec![desc, a[3]],
        abi: Abi::Stdcall,
        finish: next_mode,
    })
}

fn next_mode(m: &mut Machine, call: &Call, keep_going: u32) -> Result<InvokeOutcome> {
    let sp = m.cpu.regs[ESP];
    let cursor =
        m.dx.ddraw
            .enumerations
            .get_mut(&sp)
            .ok_or("missing DirectDraw enumeration")?;
    let desc = cursor.desc;
    if keep_going != 0 {
        if let Some(mode) = cursor.remaining.next() {
            m.memory.write_u32(desc, cursor.size)?;
            write_mode(m, desc, mode)?;
            return Ok(InvokeOutcome::Next {
                addr: call.args[4],
                args: vec![desc, call.args[3]],
                abi: Abi::Stdcall,
            });
        }
    }
    m.dx.ddraw.enumerations.remove(&sp);
    m.heap.free(desc);
    Ok(InvokeOutcome::Done(DD_OK))
}

fn read_pixel_value(src: &[u8], off: usize, bpp: u32) -> u32 {
    match bpp {
        8 => src[off] as u32,
        16 => u16::from_le_bytes([src[off], src[off + 1]]) as u32,
        24 => src[off] as u32 | ((src[off + 1] as u32) << 8) | ((src[off + 2] as u32) << 16),
        _ => u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]]),
    }
}

fn write_pixel_value(dst: &mut [u8], off: usize, bpp: u32, val: u32) {
    match bpp {
        8 => dst[off] = val as u8,
        16 => dst[off..off + 2].copy_from_slice(&(val as u16).to_le_bytes()),
        24 => {
            dst[off] = val as u8;
            dst[off + 1] = (val >> 8) as u8;
            dst[off + 2] = (val >> 16) as u8;
        }
        _ => dst[off..off + 4].copy_from_slice(&val.to_le_bytes()),
    }
}

fn decode_rgba(val: u32, bpp: u32, palette: Option<&[u32]>) -> [u8; 4] {
    match bpp {
        8 => {
            let entry = palette
                .and_then(|pal| pal.get(val as usize & 255))
                .copied()
                .unwrap_or(0);
            [entry as u8, (entry >> 8) as u8, (entry >> 16) as u8, 255]
        }
        16 => {
            let r = (((val >> 11) & 31) * 255 / 31) as u8;
            let g = (((val >> 5) & 63) * 255 / 63) as u8;
            let b = ((val & 31) * 255 / 31) as u8;
            [r, g, b, 255]
        }
        _ => [(val >> 16) as u8, (val >> 8) as u8, val as u8, 255],
    }
}

impl Machine {
    pub(crate) fn direct_primary(&self) -> bool {
        self.dx.ddraw.exclusive && self.dx.ddraw.presented != 0 && self.classic.dialog.is_none()
    }

    // A borderless cooperative window is often created at the *old* desktop
    // size. Keep its client area in sync with the actual primary surface, even
    // before the first Lock/Unlock. Leave decorated and unrelated windows alone.
    fn place_ddraw_popup(&mut self, outer: Rect) {
        let hwnd = self.dx.ddraw.coop_hwnd;
        let primary = self.gui.is_primary(hwnd);
        let Ok(window) = self.gui.window_mut(hwnd) else {
            return;
        };
        let bounds = Rect::xywh(0, 0, outer.w(), outer.h());
        if primary {
            self.classic.outer = outer;
        }
        self.classic.dirty = true;
        let resized = window.bounds != bounds;
        window.outer = outer;
        window.bounds = bounds;
        if resized {
            window.invalid = Some(bounds);
            let size = bounds.w() as u32 | (bounds.h() as u32) << 16;
            self.gui
                .post([hwnd, 0x0005, 0, size], (self.clock_us / 1000) as u32); // WM_SIZE
        }
    }

    pub(crate) fn sync_ddraw_popup(&mut self) {
        if self.dx.ddraw.saved_popup.is_some() {
            let (w, h) = self.desktop_size();
            self.place_ddraw_popup(Rect::xywh(0, 0, w, h));
        }
    }

    fn restore_ddraw_popup(&mut self) {
        if let Some(outer) = self.dx.ddraw.saved_popup.take() {
            self.place_ddraw_popup(outer);
        }
    }

    pub(crate) fn resize_ddraw(&mut self, mode: Mode) -> Result<()> {
        let surfaces = &mut self.dx.ddraw.surfaces;
        let mut targets: Vec<_> = surfaces
            .iter_mut()
            .filter_map(|(_, s)| {
                (s.caps & (DDSCAPS_PRIMARYSURFACE | DDSCAPS_BACKBUFFER) != 0).then_some(s)
            })
            .collect();
        if targets.iter().any(|s| s.locked || s.temp_dc.is_some()) {
            return Err("DirectDraw primary or backbuffer still in use".into());
        }
        let pitch = mode.w * (mode.bpp / 8);
        let mut replacements = Vec::new();
        for _ in &targets {
            match self.heap.alloc(&mut self.memory, pitch * mode.h, true) {
                Ok(p) if p != 0 => replacements.push(p),
                result => {
                    for p in replacements {
                        self.heap.free(p);
                    }
                    result?;
                    return Err("out of guest memory resizing DirectDraw buffers".into());
                }
            }
        }
        for (s, data) in targets.iter_mut().zip(replacements) {
            self.heap.free(s.data);
            s.w = mode.w;
            s.h = mode.h;
            s.bpp = mode.bpp;
            s.data = data;
            s.pitch = pitch;
        }
        if self.dx.ddraw.presented != 0 {
            self.flush_dd_primary(self.dx.ddraw.presented)?;
        }
        Ok(())
    }

    pub(super) fn drop_ddraw(&mut self, h: u32) {
        if self.dx.ddraw.ddraw_obj == h {
            self.restore_ddraw_popup();
            self.dx.ddraw.exclusive = false;
            self.dx.ddraw.ddraw_obj = 0;
            self.dx.ddraw.coop_hwnd = 0;
        }
        if self.dx.ddraw.presented == h {
            self.dx.ddraw.presented = 0;
            self.classic.dirty = true;
        }
        if let Some(s) = self.dx.ddraw.surfaces.remove(&h) {
            if s.data != 0 {
                self.heap.free(s.data);
            }
            if let Some((dc, bmp)) = s.temp_dc {
                self.graphics.release(dc, true);
                self.graphics.delete(bmp);
            }
        }
        self.dx.ddraw.palettes.remove(&h);
        self.dx.ddraw.clippers.remove(&h);
    }

    fn flush_dd_primary(&mut self, h: u32) -> Result<()> {
        self.flush_dd_primary_rect(h, None)
    }

    fn flush_dd_primary_rect(&mut self, h: u32, rect: Option<Rect>) -> Result<()> {
        let Some(s) = self.dx.ddraw.surfaces.get(&h) else {
            return Ok(());
        };
        if s.caps & DDSCAPS_PRIMARYSURFACE == 0 || s.w == 0 || s.h == 0 {
            return Ok(());
        }
        let (w, hgt, bpp, pitch, data, pal_h) = (s.w, s.h, s.bpp, s.pitch, s.data, s.palette);
        let full = Rect::xywh(0, 0, w as i32, hgt as i32);
        let need_resize = self
            .graphics
            .front
            .as_ref()
            .is_none_or(|b| b.layout.width != w as i32 || b.layout.height != hgt as i32);
        if need_resize {
            self.graphics.front = Some(Bitmap::host(w as i32, hgt as i32)?);
        }
        let r = if need_resize {
            full
        } else {
            rect.unwrap_or(full).intersection(full)
        };
        if r.empty() {
            return Ok(());
        }
        let palette = (bpp == 8 && pal_h != 0)
            .then(|| self.dx.ddraw.palettes.get(&pal_h))
            .flatten()
            .map(Vec::as_slice);
        let bytes_per = (bpp / 8) as usize;
        let src = self.memory.bytes(data, (pitch * hgt) as usize)?;
        if let Some(front) = self.graphics.front.as_mut() {
            if let Storage::Host(dst) = &mut front.data {
                let sw = w as usize;
                let sp = pitch as usize;
                for y in r.top as usize..r.bottom as usize {
                    let row = y * sp;
                    let dst_row = y * sw * 4;
                    if bpp == 16 {
                        for x in r.left as usize..r.right as usize {
                            let off = row + x * 2;
                            let val = u16::from_le_bytes([src[off], src[off + 1]]) as u32;
                            let out = dst_row + x * 4;
                            dst[out] = (((val >> 11) & 31) * 255 / 31) as u8;
                            dst[out + 1] = (((val >> 5) & 63) * 255 / 63) as u8;
                            dst[out + 2] = ((val & 31) * 255 / 31) as u8;
                            dst[out + 3] = 255;
                        }
                    } else {
                        for x in r.left as usize..r.right as usize {
                            let px = read_pixel_value(src, row + x * bytes_per, bpp);
                            let rgba = decode_rgba(px, bpp, palette);
                            let out = dst_row + x * 4;
                            dst[out..out + 4].copy_from_slice(&rgba);
                        }
                    }
                }
            }
            front.dirty = Some(front.dirty.map_or(r, |old| old.union(r)));
        }
        if let Some(w) = self.gui.window.as_mut() {
            w.visible = true;
        }
        self.dx.ddraw.presented = h;
        self.classic.dirty = true;
        Ok(())
    }

    fn dd_blit(
        &mut self,
        dst_h: u32,
        dst_r: Option<Rect>,
        src_h: u32,
        src_r: Option<Rect>,
        flags: u32,
        fill_color: Option<u32>,
    ) -> Result<()> {
        let dst = self
            .dx
            .ddraw
            .surfaces
            .get(&dst_h)
            .cloned()
            .ok_or("unknown dst DirectDraw surface")?;
        let dr = dst_r
            .unwrap_or(Rect::xywh(0, 0, dst.w as i32, dst.h as i32))
            .intersection(Rect::xywh(0, 0, dst.w as i32, dst.h as i32));
        if dr.empty() {
            return Ok(());
        }
        let db = (dst.bpp / 8) as usize;
        if flags & DDBLT_COLORFILL != 0 {
            let color = fill_color.unwrap_or(0);
            let out = self
                .memory
                .bytes_mut(dst.data, (dst.pitch * dst.h) as usize)?;
            for y in dr.top as usize..dr.bottom as usize {
                let row = y * dst.pitch as usize;
                for x in dr.left as usize..dr.right as usize {
                    write_pixel_value(out, row + x * db, dst.bpp, color);
                }
            }
            return self.flush_dd_primary_rect(dst_h, Some(dr));
        }
        if src_h == 0 {
            return Ok(());
        }
        let src = self
            .dx
            .ddraw
            .surfaces
            .get(&src_h)
            .cloned()
            .ok_or("unknown src DirectDraw surface")?;
        let sr = src_r
            .unwrap_or(Rect::xywh(0, 0, src.w as i32, src.h as i32))
            .intersection(Rect::xywh(0, 0, src.w as i32, src.h as i32));
        if sr.empty() {
            return Ok(());
        }
        let sb = (src.bpp / 8) as usize;
        let use_key = flags & (DDBLT_KEYSRC | DDBLTFAST_SRCCOLORKEY) != 0;
        let src_bytes = self
            .memory
            .bytes(src.data, (src.pitch * src.h) as usize)?
            .to_vec();
        let dst_bytes = self
            .memory
            .bytes_mut(dst.data, (dst.pitch * dst.h) as usize)?;
        let (dw, dh) = (dr.w() as usize, dr.h() as usize);
        let (sw, sh) = (sr.w() as usize, sr.h() as usize);
        for dy in 0..dh {
            let sy = sr.top as usize + (dy * sh) / dh;
            let dst_row = (dr.top as usize + dy) * dst.pitch as usize;
            let src_row = sy * src.pitch as usize;
            for dx in 0..dw {
                let sx = sr.left as usize + (dx * sw) / dw;
                let px = read_pixel_value(&src_bytes, src_row + sx * sb, src.bpp);
                if use_key {
                    if let Some((lo, hi)) = src.src_key {
                        if px >= lo && px <= hi {
                            continue;
                        }
                    }
                }
                let converted = if src.bpp == dst.bpp {
                    px
                } else {
                    let [r, g, b, _] = decode_rgba(px, src.bpp, None);
                    match dst.bpp {
                        16 => {
                            (((r as u32) >> 3) << 11) | (((g as u32) >> 2) << 5) | ((b as u32) >> 3)
                        }
                        _ => ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
                    }
                };
                write_pixel_value(
                    dst_bytes,
                    dst_row + (dr.left as usize + dx) * db,
                    dst.bpp,
                    converted,
                );
            }
        }
        self.flush_dd_primary_rect(dst_h, Some(dr))
    }
}

fn create_dd_surface(m: &mut Machine, w: u32, h: u32, bpp: u32, caps: u32) -> Result<u32> {
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err(format!("invalid DirectDraw surface {w}x{h}"));
    }
    let pitch = w * (bpp / 8);
    let data = m.allocate(pitch * h)?;
    let obj = m.object(DdSurface)?;
    m.dx.ddraw.surfaces.insert(
        obj,
        self::DdSurface {
            w,
            h,
            bpp,
            pitch,
            data,
            caps,
            ..Default::default()
        },
    );
    Ok(obj)
}

pub(super) fn invoke(m: &mut Machine, kind: Interface, n: &str, a: &[u32]) -> Result<u32> {
    let h = a[0];
    match (kind, n) {
        (
            Draw1 | Draw,
            "Compact"
            | "FlipToGDISurface"
            | "Initialize"
            | "RestoreAllSurfaces"
            | "TestCooperativeLevel"
            | "WaitForVerticalBlank",
        ) => {}
        (Draw1 | Draw, "SetCooperativeLevel") => {
            let flags = DDSCL_EXCLUSIVE | DDSCL_FULLSCREEN;
            let fullscreen = a[2] & flags == flags;
            if !fullscreen || m.dx.ddraw.coop_hwnd != a[1] {
                m.restore_ddraw_popup();
            }
            m.dx.ddraw.coop_hwnd = a[1];
            m.dx.ddraw.exclusive = a[2] & DDSCL_EXCLUSIVE != 0;
            m.dx.ddraw.ddraw_obj = h;
            if fullscreen && m.dx.ddraw.saved_popup.is_none() && a[1] != 0 {
                m.dx.ddraw.saved_popup = m
                    .gui
                    .window(a[1])
                    .ok()
                    .filter(|w| {
                        w.style & 0x8000_0000 != 0
                            && w.bounds.w() == w.outer.w()
                            && w.bounds.h() == w.outer.h()
                    })
                    .map(|w| w.outer);
                m.sync_ddraw_popup();
            }
        }
        (Draw1 | Draw, "GetFourCCCodes") => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
        }
        (Draw1 | Draw, "GetGDISurface") => {
            let primary =
                m.dx.ddraw
                    .surfaces
                    .iter()
                    .find(|(_, s)| s.caps & DDSCAPS_PRIMARYSURFACE != 0)
                    .map(|(&id, _)| id);
            let Some(id) = primary else {
                return Ok(DDERR_NOTFOUND);
            };
            m.retain(id)?;
            m.memory.write_u32(a[1], id)?;
        }
        (Draw1 | Draw, "DuplicateSurface") => {
            let src =
                m.dx.ddraw
                    .surfaces
                    .get(&a[1])
                    .ok_or("invalid src surface")?
                    .clone();
            let dup = create_dd_surface(m, src.w, src.h, src.bpp, src.caps)?;
            let bytes = m
                .memory
                .bytes(src.data, (src.pitch * src.h) as usize)?
                .to_vec();
            let dst_ptr = m.dx.ddraw.surfaces[&dup].data;
            m.memory.write(dst_ptr, &bytes)?;
            m.memory.write_u32(a[2], dup)?;
        }
        (Draw1 | Draw, "GetSurfaceFromDC") => return Ok(DDERR_NOTFOUND),
        (Draw1 | Draw, "StartModeTest" | "EvaluateMode") => return Ok(0x8000_4001),
        (Draw1 | Draw, "SetDisplayMode") => {
            let (w, hgt, bpp) = (a[1], a[2], a[3]);
            if !(1..=4096).contains(&w)
                || !(1..=4096).contains(&hgt)
                || !matches!(bpp, 8 | 16 | 24 | 32)
            {
                return Ok(DDERR_INVALIDPARAMS);
            }
            if w * hgt > 8_388_608 || kind == Draw && !matches!(a[4], 0 | 60) {
                return Ok(DDERR_INVALIDPARAMS);
            }
            if m.change_mode(Mode { w, h: hgt, bpp }).is_err() {
                return Ok(DDERR_SURFACEBUSY);
            }
        }
        (Draw1 | Draw, "RestoreDisplayMode") => {
            // Avoid an intermediate fullscreen WM_SIZE when restoring a
            // window whose original placement differed from the desktop.
            let popup = m.dx.ddraw.saved_popup.take();
            if m.change_mode(m.display.saved).is_err() {
                m.dx.ddraw.saved_popup = popup;
                return Ok(DDERR_SURFACEBUSY);
            }
            if let Some(outer) = popup {
                m.place_ddraw_popup(outer);
            }
            m.dx.ddraw.exclusive = false;
        }
        (Draw1 | Draw, "GetDisplayMode") => {
            if a[1] == 0 || !matches!(m.memory.read_u32(a[1])?, 108 | 124) {
                return Ok(DDERR_INVALIDPARAMS);
            }
            write_mode(m, a[1], m.display.current)?;
        }
        (Draw1 | Draw, "GetMonitorFrequency") => m.memory.write_u32(a[1], 60)?,
        (Draw1 | Draw, "GetScanLine") => m.memory.write_u32(a[1], 0)?,
        (Draw1 | Draw, "GetVerticalBlankStatus") => m.memory.write_u32(a[1], 1)?,
        (Draw1 | Draw, "GetAvailableVidMem") => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 64 << 20)?;
            }
            if a[3] != 0 {
                m.memory.write_u32(a[3], 64 << 20)?;
            }
        }
        (Draw1 | Draw, "GetCaps") => {
            if a[1] != 0 {
                let sz = m.memory.read_u32(a[1])?.clamp(4, 380) as usize;
                m.memory.bytes_mut(a[1], sz)?.fill(0);
                m.memory.write_u32(a[1], sz as u32)?;
            }
            if a[2] != 0 {
                let sz = m.memory.read_u32(a[2])?.clamp(4, 380) as usize;
                m.memory.bytes_mut(a[2], sz)?.fill(0);
                m.memory.write_u32(a[2], sz as u32)?;
            }
        }
        (Draw1 | Draw, "GetDeviceIdentifier") => {
            m.memory.bytes_mut(a[1], 1068)?.fill(0);
            m.memory.write(a[1], b"stratum32")?;
            m.memory.write(a[1] + 512, b"Stratum32 DirectDraw 7")?;
        }
        (Draw1 | Draw, "CreatePalette") => {
            let mut entries = vec![0u32; 256];
            if a[2] != 0 {
                for (i, slot) in entries.iter_mut().enumerate() {
                    *slot = m.memory.read_u32(a[2] + i as u32 * 4)?;
                }
            }
            let obj = m.give(DdPalette, a[3])?;
            m.dx.ddraw.palettes.insert(obj, entries);
        }
        (Draw1 | Draw, "CreateClipper") => {
            let obj = m.give(DdClipper, a[2])?;
            m.dx.ddraw.clippers.insert(obj, 0);
        }
        (Draw1 | Draw, "CreateSurface") => {
            let desc = a[1];
            let req = m.memory.read_u32(desc)?;
            m.memory.bytes(desc, if req == 108 { 108 } else { 124 })?;
            let flags = m.memory.read_u32(desc + 4)?;
            let caps = if flags & DDSD_CAPS != 0 {
                m.memory.read_u32(desc + 104)?
            } else {
                0
            };
            let Mode {
                w: mw,
                h: mh,
                bpp: mbpp,
            } = m.display.current;
            let is_primary = caps & DDSCAPS_PRIMARYSURFACE != 0;
            let w = if !is_primary && flags & DDSD_WIDTH != 0 {
                m.memory.read_u32(desc + 12)?
            } else {
                mw
            };
            let hgt = if !is_primary && flags & DDSD_HEIGHT != 0 {
                m.memory.read_u32(desc + 8)?
            } else {
                mh
            };
            let bpp = if flags & DDSD_PIXELFORMAT != 0 {
                match m.memory.read_u32(desc + 72 + 12)? {
                    v @ (8 | 16 | 24 | 32) => v,
                    _ => mbpp,
                }
            } else {
                mbpp
            };
            let primary = create_dd_surface(m, w, hgt, bpp, caps)?;
            if is_primary
                && caps & (DDSCAPS_COMPLEX | DDSCAPS_FLIP) == (DDSCAPS_COMPLEX | DDSCAPS_FLIP)
                && flags & DDSD_BACKBUFFERCOUNT != 0
                && m.memory.read_u32(desc + 20)? >= 1
            {
                let back = create_dd_surface(m, w, hgt, bpp, DDSCAPS_BACKBUFFER)?;
                m.dx.ddraw.surfaces.get_mut(&primary).unwrap().attached = back;
            }
            m.memory.write_u32(a[2], primary)?;
        }
        (DdPalette, "GetCaps") => m.memory.write_u32(a[1], 0)?,
        (DdPalette, "Initialize") => {}
        (DdPalette, "SetEntries") => {
            let start = a[2] as usize;
            let count = a[3] as usize;
            let entries = (0..count)
                .map(|i| m.memory.read_u32(a[4] + i as u32 * 4))
                .collect::<Result<Vec<_>>>()?;
            let pal = m.dx.ddraw.palettes.get_mut(&h).ok_or("invalid palette")?;
            for (i, v) in entries.into_iter().enumerate() {
                if let Some(slot) = pal.get_mut(start + i) {
                    *slot = v;
                }
            }
        }
        (DdPalette, "GetEntries") => {
            let start = a[2] as usize;
            let count = a[3] as usize;
            let pal =
                m.dx.ddraw
                    .palettes
                    .get(&h)
                    .ok_or("invalid palette")?
                    .clone();
            for i in 0..count {
                let v = pal.get(start + i).copied().unwrap_or(0);
                m.memory.write_u32(a[4] + i as u32 * 4, v)?;
            }
        }
        (DdClipper, "SetHWnd") => {
            m.dx.ddraw.clippers.insert(h, a[2]);
        }
        (DdClipper, "GetHWnd") => {
            let hwnd = m.dx.ddraw.clippers.get(&h).copied().unwrap_or(0);
            m.memory.write_u32(a[1], hwnd)?;
        }
        (DdClipper, "Initialize" | "SetClipList") => {}
        (DdClipper, "IsClipListChanged") => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
        }
        (DdClipper, "GetClipList") => {
            if a[3] != 0 {
                m.memory.write_u32(a[3], 32)?;
            }
            if a[2] == 0 {
                return Ok(DD_OK);
            }
            let (w, hgt) = m.desktop_size();
            m.memory.bytes_mut(a[2], 32)?.fill(0);
            m.memory.write_u32(a[2], 32)?;
            m.memory.write_u32(a[2] + 4, 1)?;
            m.memory.write_u32(a[2] + 8, 0)?;
            m.memory.write_u32(a[2] + 12, 16)?;
            m.memory.write_u32(a[2] + 24, w as u32)?;
            m.memory.write_u32(a[2] + 28, hgt as u32)?;
        }
        (
            DdSurface,
            "IsLost"
            | "Restore"
            | "PageLock"
            | "PageUnlock"
            | "GetBltStatus"
            | "GetFlipStatus"
            | "Initialize"
            | "SetPriority"
            | "SetLOD"
            | "SetPrivateData"
            | "FreePrivateData"
            | "AddOverlayDirtyRect"
            | "SetOverlayPosition"
            | "UpdateOverlay"
            | "UpdateOverlayDisplay"
            | "UpdateOverlayZOrder"
            | "SetSurfaceDesc",
        ) => {}
        (DdSurface, "ChangeUniquenessValue") => {
            m.dx.ddraw.uniqueness = m.dx.ddraw.uniqueness.wrapping_add(1);
        }
        (DdSurface, "GetUniquenessValue") => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], m.dx.ddraw.uniqueness)?;
            }
        }
        (DdSurface, "GetPriority" | "GetLOD") => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
        }
        (DdSurface, "GetPrivateData") => return Ok(DDERR_NOTFOUND),
        (DdSurface, "GetOverlayPosition") => return Ok(0x8876_0258), // DDERR_NOOVERLAYHW
        (DdSurface, "GetDDInterface") => {
            let dd = m.dx.ddraw.ddraw_obj;
            if dd == 0 {
                return Ok(DDERR_NOTFOUND);
            }
            m.retain(dd)?;
            m.memory.write_u32(a[1], dd)?;
        }
        (DdSurface, "AddAttachedSurface") => {
            m.dx.ddraw
                .surfaces
                .get_mut(&h)
                .ok_or("invalid surface")?
                .attached = a[1];
        }
        (DdSurface, "DeleteAttachedSurface") => {
            if let Some(s) = m.dx.ddraw.surfaces.get_mut(&h) {
                if s.attached == a[2] || a[2] == 0 {
                    s.attached = 0;
                }
            }
        }
        (DdSurface, "BltBatch") => {}
        (DdSurface, "EnumAttachedSurfaces" | "EnumOverlayZOrders") => {}
        (DdSurface, "GetCaps") => {
            let caps = m.dx.ddraw.surfaces.get(&h).ok_or("invalid surface")?.caps;
            m.memory.write_u32(a[1], caps)?;
        }
        (DdSurface, "GetSurfaceDesc") => {
            let s =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .clone();
            write_surface_desc(m, a[1], &s, false)?;
        }
        (DdSurface, "GetPixelFormat") => {
            let bpp = m.dx.ddraw.surfaces.get(&h).ok_or("invalid surface")?.bpp;
            write_pixel_format(m, a[1], bpp)?;
        }
        (DdSurface, "GetAttachedSurface") => {
            let want = m.memory.read_u32(a[1])?;
            let attached =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .attached;
            if attached == 0 || (want != 0 && want & DDSCAPS_BACKBUFFER == 0) {
                return Ok(DDERR_NOTFOUND);
            }
            m.retain(attached)?;
            m.memory.write_u32(a[2], attached)?;
        }
        (DdSurface, "SetPalette") => {
            let pal = a[1];
            m.dx.ddraw
                .surfaces
                .get_mut(&h)
                .ok_or("invalid surface")?
                .palette = pal;
        }
        (DdSurface, "GetPalette") => {
            let pal =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .palette;
            if pal != 0 {
                m.retain(pal)?;
            }
            m.memory.write_u32(a[1], pal)?;
        }
        (DdSurface, "SetClipper") => {
            m.dx.ddraw
                .surfaces
                .get_mut(&h)
                .ok_or("invalid surface")?
                .clipper = a[1];
        }
        (DdSurface, "GetClipper") => {
            let clip =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .clipper;
            if clip != 0 {
                m.retain(clip)?;
            }
            m.memory.write_u32(a[1], clip)?;
        }
        (DdSurface, "SetColorKey") => {
            let lo = m.memory.read_u32(a[2])?;
            let hi = m.memory.read_u32(a[2] + 4)?;
            m.dx.ddraw
                .surfaces
                .get_mut(&h)
                .ok_or("invalid surface")?
                .src_key = Some((lo, hi));
        }
        (DdSurface, "GetColorKey") => {
            let Some((lo, hi)) =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .src_key
            else {
                return Ok(DDERR_NOTFOUND);
            };
            m.memory.write_u32(a[2], lo)?;
            m.memory.write_u32(a[2] + 4, hi)?;
        }
        (DdSurface, "Lock") => {
            let s =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .clone();
            if s.locked {
                return Ok(DDERR_SURFACEBUSY);
            }
            let (ptr, lock_rect) = if a[1] != 0 {
                let r = Rect::read(&m.memory, a[1])?;
                (
                    s.data + r.top.max(0) as u32 * s.pitch + r.left.max(0) as u32 * (s.bpp / 8),
                    Some(r),
                )
            } else {
                (s.data, None)
            };
            let mut out = s.clone();
            out.data = ptr;
            write_surface_desc(m, a[2], &out, true)?;
            let slot = m.dx.ddraw.surfaces.get_mut(&h).unwrap();
            slot.locked = true;
            slot.locked_rect = lock_rect;
        }
        (DdSurface, "Unlock") => {
            let s = m.dx.ddraw.surfaces.get_mut(&h).ok_or("invalid surface")?;
            s.locked = false;
            let lock_rect = s.locked_rect.take();
            if s.attached == 0 {
                m.flush_dd_primary_rect(h, lock_rect)?;
            }
        }
        (DdSurface, "Blt") => {
            let dst_r = if a[1] != 0 {
                Some(Rect::read(&m.memory, a[1])?)
            } else {
                None
            };
            let src_r = if a[3] != 0 {
                Some(Rect::read(&m.memory, a[3])?)
            } else {
                None
            };
            let fill = if a[4] & DDBLT_COLORFILL != 0 && a[5] != 0 {
                Some(m.memory.read_u32(a[5] + 80)?)
            } else {
                None
            };
            m.dd_blit(h, dst_r, a[2], src_r, a[4], fill)?;
        }
        (DdSurface, "BltFast") => {
            let (dx, dy) = (a[1] as i32, a[2] as i32);
            let src_r = if a[4] != 0 {
                Rect::read(&m.memory, a[4])?
            } else {
                let s =
                    m.dx.ddraw
                        .surfaces
                        .get(&a[3])
                        .ok_or("invalid src surface")?;
                Rect::xywh(0, 0, s.w as i32, s.h as i32)
            };
            let dst_r = Rect::xywh(dx, dy, src_r.w(), src_r.h());
            m.dd_blit(h, Some(dst_r), a[3], Some(src_r), a[5], None)?;
        }
        (DdSurface, "Flip") => {
            let attached =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .attached;
            if attached != 0 {
                let primary = &m.dx.ddraw.surfaces[&h];
                let Some(back) = m.dx.ddraw.surfaces.get(&attached) else {
                    return Ok(DDERR_INVALIDPARAMS);
                };
                if (primary.w, primary.h, primary.pitch, primary.bpp)
                    != (back.w, back.h, back.pitch, back.bpp)
                {
                    return Ok(DDERR_INVALIDPARAMS);
                }
                if primary.locked
                    || back.locked
                    || primary.temp_dc.is_some()
                    || back.temp_dc.is_some()
                {
                    return Ok(DDERR_SURFACEBUSY);
                }
                let p_data = primary.data;
                let b_data = back.data;
                m.dx.ddraw.surfaces.get_mut(&h).unwrap().data = b_data;
                m.dx.ddraw.surfaces.get_mut(&attached).unwrap().data = p_data;
            }
            m.flush_dd_primary(h)?;
            m.dx.render.frames += 1;
            m.state = State::Yield(Yield::Poll);
        }
        (DdSurface, "GetDC") => {
            let s =
                m.dx.ddraw
                    .surfaces
                    .get(&h)
                    .ok_or("invalid surface")?
                    .clone();
            if s.temp_dc.is_some() {
                return Ok(DDERR_SURFACEBUSY);
            }
            let dc = m.graphics.create_dc(true, None)?;
            let mut bmp = Bitmap::host(s.w as i32, s.h as i32)?;
            let src = m.memory.bytes(s.data, (s.pitch * s.h) as usize)?.to_vec();
            let pal = (s.palette != 0)
                .then(|| m.dx.ddraw.palettes.get(&s.palette).cloned())
                .flatten();
            let sb = (s.bpp / 8) as usize;
            if let Storage::Host(dst) = &mut bmp.data {
                for y in 0..s.h as usize {
                    let row = y * s.pitch as usize;
                    for x in 0..s.w as usize {
                        let px = read_pixel_value(&src, row + x * sb, s.bpp);
                        let rgba = decode_rgba(px, s.bpp, pal.as_deref());
                        let out = (y * s.w as usize + x) * 4;
                        dst[out..out + 4].copy_from_slice(&rgba);
                    }
                }
            }
            let bmp_h = m.graphics.create(crate::gdi::Object::Bitmap(bmp))?;
            m.graphics.select(dc, bmp_h)?;
            m.dx.ddraw.surfaces.get_mut(&h).unwrap().temp_dc = Some((dc, bmp_h));
            m.memory.write_u32(a[1], dc)?;
        }
        (DdSurface, "ReleaseDC") => {
            let Some((dc, bmp_h)) =
                m.dx.ddraw
                    .surfaces
                    .get_mut(&h)
                    .ok_or("invalid surface")?
                    .temp_dc
                    .take()
            else {
                return Ok(DDERR_INVALIDPARAMS);
            };
            let (_, snap) = m.graphics.snapshot(&m.memory, dc)?;
            m.graphics.release(dc, true);
            m.graphics.delete(bmp_h);
            let s = m.dx.ddraw.surfaces[&h].clone();
            let db = (s.bpp / 8) as usize;
            let dst = m.memory.bytes_mut(s.data, (s.pitch * s.h) as usize)?;
            for y in 0..s.h as usize {
                let row = y * s.pitch as usize;
                for x in 0..s.w as usize {
                    let off = (y * s.w as usize + x) * 4;
                    let (r, g, b) = (snap[off], snap[off + 1], snap[off + 2]);
                    let val = match s.bpp {
                        16 => {
                            (((r as u32) >> 3) << 11) | (((g as u32) >> 2) << 5) | ((b as u32) >> 3)
                        }
                        _ => ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
                    };
                    write_pixel_value(dst, row + x * db, s.bpp, val);
                }
            }
            m.flush_dd_primary(h)?;
        }
        _ => return Err(format!("unimplemented {}::{n}", kind.name())),
    }
    Ok(DD_OK)
}
