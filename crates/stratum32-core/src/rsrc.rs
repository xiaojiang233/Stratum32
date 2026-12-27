//! PE32 .rsrc resource directory lookup and decoders (RT_BITMAP, RT_MENU,
//! RT_STRING, RT_DIALOG, RT_ACCELERATOR).
use crate::{
    gdi::{Bitmap, Layout, Rect, Storage},
    memory::Memory,
    Result,
};

pub(crate) const RT_BITMAP: u32 = 2;
pub(crate) const RT_MENU: u32 = 4;
pub(crate) const RT_DIALOG: u32 = 5;
pub(crate) const RT_STRING: u32 = 6;
pub(crate) const RT_ACCELERATOR: u32 = 9;
pub(crate) const RT_GROUP_CURSOR: u32 = 12;
pub(crate) const RT_GROUP_ICON: u32 = 14;

#[derive(Clone, Debug)]
pub(crate) enum ResId {
    Id(u32),
    Name(String),
}

impl ResId {
    pub fn from_param(mem: &Memory, p: u32, wide: bool) -> Result<Self> {
        if p <= 0xffff {
            Ok(Self::Id(p))
        } else {
            let s = mem.string(p, wide)?;
            if let Some(rest) = s.strip_prefix('#') {
                if let Ok(id) = rest.parse::<u32>() {
                    return Ok(Self::Id(id));
                }
            }
            Ok(Self::Name(s))
        }
    }
}

fn dir_lookup(mem: &Memory, rsrc_va: u32, dir_off: u32, want: Option<&ResId>) -> Option<u32> {
    let base = rsrc_va.checked_add(dir_off)?;
    let num_named = mem.read_u16(base + 12).ok()? as u32;
    let num_id = mem.read_u16(base + 14).ok()? as u32;
    let total = num_named + num_id;
    let mut first = None;
    for i in 0..total.min(4096) {
        let entry = base + 16 + i * 8;
        let name_field = mem.read_u32(entry).ok()?;
        let data_field = mem.read_u32(entry + 4).ok()?;
        if first.is_none() {
            first = Some(data_field);
        }
        let Some(target) = want else {
            return Some(data_field);
        };
        let matched = match (target, name_field & 0x8000_0000 != 0) {
            (ResId::Id(id), false) => (name_field & 0xffff) == *id,
            (ResId::Name(s), true) => {
                let str_va = rsrc_va + (name_field & 0x7fff_ffff);
                if let Ok(len) = mem.read_u16(str_va) {
                    let mut units = Vec::with_capacity(len as usize);
                    for k in 0..len as u32 {
                        if let Ok(u) = mem.read_u16(str_va + 2 + k * 2) {
                            units.push(u);
                        }
                    }
                    String::from_utf16_lossy(&units).eq_ignore_ascii_case(s)
                } else {
                    false
                }
            }
            _ => false,
        };
        if matched {
            return Some(data_field);
        }
    }
    if want.is_none() {
        first
    } else {
        None
    }
}

/// Returns `(data_va, size)` of a PE resource entry inside the loaded module image.
pub(crate) fn find_resource(
    mem: &Memory,
    mod_base: u32,
    rsrc: (u32, u32),
    res_type: &ResId,
    res_name: &ResId,
    lang: u16,
) -> Option<(u32, u32)> {
    let (rsrc_va, rsrc_sz) = rsrc;
    if rsrc_va == 0 || rsrc_sz < 16 {
        return None;
    }
    let l1 = dir_lookup(mem, rsrc_va, 0, Some(res_type))?;
    if l1 & 0x8000_0000 == 0 {
        return None;
    }
    let l2 = dir_lookup(mem, rsrc_va, l1 & 0x7fff_ffff, Some(res_name))?;
    if l2 & 0x8000_0000 == 0 {
        return None;
    }
    let l3_dir = l2 & 0x7fff_ffff;
    let l3 = if lang != 0 {
        dir_lookup(mem, rsrc_va, l3_dir, Some(&ResId::Id(lang as u32)))
            .or_else(|| dir_lookup(mem, rsrc_va, l3_dir, None))
    } else {
        dir_lookup(mem, rsrc_va, l3_dir, None)
    }?;
    if l3 & 0x8000_0000 != 0 {
        return None;
    }
    let data_entry = rsrc_va + l3;
    let rva = mem.read_u32(data_entry).ok()?;
    let size = mem.read_u32(data_entry + 4).ok()?;
    Some((mod_base.wrapping_add(rva), size))
}

pub(crate) fn load_string(
    mem: &Memory,
    mod_base: u32,
    rsrc: (u32, u32),
    id: u32,
) -> Option<String> {
    let bundle = (id >> 4) + 1;
    let index = (id & 15) as usize;
    let (va, size) = find_resource(
        mem,
        mod_base,
        rsrc,
        &ResId::Id(RT_STRING),
        &ResId::Id(bundle),
        0,
    )?;
    let mut pos = va;
    let end = va.saturating_add(size);
    for i in 0..16 {
        if pos + 2 > end {
            return None;
        }
        let len = mem.read_u16(pos).ok()? as u32;
        pos += 2;
        if pos + len * 2 > end {
            return None;
        }
        if i == index {
            let mut units = Vec::with_capacity(len as usize);
            for k in 0..len {
                units.push(mem.read_u16(pos + k * 2).ok()?);
            }
            return Some(String::from_utf16_lossy(&units));
        }
        pos += len * 2;
    }
    None
}

#[derive(Clone, Debug)]
pub(crate) struct MenuEntry {
    pub id: u32,
    pub flags: u32,
    pub text: String,
    pub children: Vec<MenuEntry>,
}

fn read_u16_str(mem: &Memory, mut pos: u32, end: u32) -> Result<(String, u32)> {
    let mut units = Vec::new();
    while pos + 2 <= end {
        let u = mem.read_u16(pos)?;
        pos += 2;
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Ok((String::from_utf16_lossy(&units), pos))
}

fn parse_menu_items(
    mem: &Memory,
    mut pos: u32,
    end: u32,
    depth: u32,
) -> Result<(Vec<MenuEntry>, u32)> {
    if depth > 8 {
        return Ok((Vec::new(), pos));
    }
    let mut items = Vec::new();
    while pos + 4 <= end {
        let raw_flags = mem.read_u16(pos)? as u32;
        pos += 2;
        let is_popup = raw_flags & 0x10 != 0;
        let is_end = raw_flags & 0x80 != 0;
        let id = if is_popup {
            0
        } else {
            let v = mem.read_u16(pos)? as u32;
            pos += 2;
            v
        };
        let (text, next) = read_u16_str(mem, pos, end)?;
        pos = next;
        let flags = if id == 0 && text.is_empty() && !is_popup {
            raw_flags | 0x800 // MF_SEPARATOR
        } else {
            raw_flags & !0x80
        };
        let children = if is_popup {
            let (sub, after) = parse_menu_items(mem, pos, end, depth + 1)?;
            pos = after;
            sub
        } else {
            Vec::new()
        };
        items.push(MenuEntry {
            id,
            flags,
            text,
            children,
        });
        if is_end {
            break;
        }
    }
    Ok((items, pos))
}

pub(crate) fn load_menu(
    mem: &Memory,
    mod_base: u32,
    rsrc: (u32, u32),
    name: &ResId,
) -> Result<Option<Vec<MenuEntry>>> {
    let Some((va, size)) = find_resource(mem, mod_base, rsrc, &ResId::Id(RT_MENU), name, 0) else {
        return Ok(None);
    };
    if size < 4 {
        return Ok(None);
    }
    let version = mem.read_u16(va)?;
    let hdr_size = mem.read_u16(va + 2)? as u32;
    if version != 0 {
        return Ok(None);
    }
    let (items, _) = parse_menu_items(mem, va + 4 + hdr_size, va + size, 0)?;
    Ok(Some(items))
}

pub(crate) fn load_accelerators(
    mem: &Memory,
    mod_base: u32,
    rsrc: (u32, u32),
    name: &ResId,
) -> Vec<(u8, u16, u16)> {
    let Some((va, size)) = find_resource(mem, mod_base, rsrc, &ResId::Id(RT_ACCELERATOR), name, 0)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut pos = va;
    let end = va + size;
    while pos + 8 <= end {
        let Ok(flags) = mem.read_u8(pos) else { break };
        let Ok(key) = mem.read_u16(pos + 2) else {
            break;
        };
        let Ok(cmd) = mem.read_u16(pos + 4) else {
            break;
        };
        out.push((flags, key, cmd));
        pos += 8;
        if flags & 0x80 != 0 {
            break;
        }
    }
    out
}

/// Decode a Windows RT_BITMAP resource (BITMAPCOREHEADER 12 or BITMAPINFOHEADER 40+,
/// 1/4/8/16/24/32 bpp) into an RGBA8888 host Bitmap.
pub(crate) fn decode_bitmap(mem: &Memory, va: u32, size: u32) -> Result<Bitmap> {
    if size < 12 {
        return Err("truncated RT_BITMAP header".into());
    }
    let hdr_sz = mem.read_u32(va)?;
    let (w, raw_h, bpp, comp, clr_used, rgb_triple) = if hdr_sz == 12 {
        let w = mem.read_u16(va + 4)? as i32;
        let h = mem.read_u16(va + 6)? as i32;
        let bpp = mem.read_u16(va + 10)? as usize;
        (w, h, bpp, 0u32, 0usize, true)
    } else if hdr_sz >= 40 && hdr_sz <= size {
        (
            mem.read_u32(va + 4)? as i32,
            mem.read_u32(va + 8)? as i32,
            mem.read_u16(va + 14)? as usize,
            mem.read_u32(va + 16)?,
            mem.read_u32(va + 32)? as usize,
            false,
        )
    } else {
        return Err(format!("invalid RT_BITMAP header size {hdr_sz}"));
    };
    let top_down = raw_h < 0;
    let h = raw_h.abs();
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) || !matches!(comp, 0 | 3) {
        return Err(format!("unsupported RT_BITMAP {w}x{h} comp={comp}"));
    }
    let pal_count = if bpp <= 8 {
        if clr_used != 0 {
            clr_used.min(256)
        } else {
            1 << bpp
        }
    } else if comp == 3 {
        3
    } else {
        0
    };
    let pal_va = va + hdr_sz;
    let entry_sz = if rgb_triple { 3 } else { 4 };
    let pal_bytes = pal_count * entry_sz;
    let mut palette = Vec::with_capacity(pal_count);
    for i in 0..pal_count {
        let off = pal_va + (i * entry_sz) as u32;
        let b = mem.read_u8(off)?;
        let g = mem.read_u8(off + 1)?;
        let r = mem.read_u8(off + 2)?;
        palette.push([r, g, b, 255]);
    }
    let pix_va = pal_va + pal_bytes as u32;
    let stride = (w as usize * bpp).div_ceil(32) * 4;
    let need = stride.checked_mul(h as usize).ok_or("RT_BITMAP overflow")?;
    let src = mem.bytes(pix_va, need)?;
    let mut bmp = Bitmap::host(w, h)?;
    let Storage::Host(dst) = &mut bmp.data else {
        unreachable!()
    };
    for y in 0..h as usize {
        let sy = if top_down { y } else { h as usize - 1 - y };
        let row = &src[sy * stride..sy * stride + stride];
        for x in 0..w as usize {
            let rgba = match bpp {
                1 => {
                    let idx = (row[x / 8] >> (7 - (x & 7))) & 1;
                    palette.get(idx as usize).copied().unwrap_or([0, 0, 0, 255])
                }
                4 => {
                    let idx = if x & 1 == 0 {
                        row[x / 2] >> 4
                    } else {
                        row[x / 2] & 0xf
                    };
                    palette.get(idx as usize).copied().unwrap_or([0, 0, 0, 255])
                }
                8 => {
                    let idx = row[x] as usize;
                    palette.get(idx).copied().unwrap_or([0, 0, 0, 255])
                }
                16 => {
                    let word = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]) as u32;
                    let r = (((word >> 10) & 31) * 255 / 31) as u8;
                    let g = (((word >> 5) & 31) * 255 / 31) as u8;
                    let b = ((word & 31) * 255 / 31) as u8;
                    [r, g, b, 255]
                }
                24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                32 => [row[x * 4 + 2], row[x * 4 + 1], row[x * 4], 255],
                _ => return Err(format!("unsupported RT_BITMAP bpp {bpp}")),
            };
            let out = (y * w as usize + x) * 4;
            dst[out..out + 4].copy_from_slice(&rgba);
        }
    }
    bmp.dirty = Some(Rect::new(0, 0, w, h));
    let _ = Layout::dib; // keep import clean if unused
    Ok(bmp)
}

#[derive(Clone, Debug)]
pub(crate) struct DlgControl {
    pub class: String,
    pub id: u32,
    pub style: u32,
    pub rect: Rect,
    pub text: String,
}

#[derive(Clone, Debug)]
pub(crate) struct DlgTemplate {
    pub style: u32,
    pub ex_style: u32,
    pub class: String,
    pub rect: Rect,
    pub title: String,
    pub controls: Vec<DlgControl>,
}

fn align4(va: u32) -> u32 {
    (va + 3) & !3
}

fn read_sz_or_ord(mem: &Memory, mut pos: u32, end: u32) -> Result<(String, u32)> {
    if pos + 2 > end {
        return Ok((String::new(), pos));
    }
    let first = mem.read_u16(pos)?;
    if first == 0 {
        Ok((String::new(), pos + 2))
    } else if first == 0xffff {
        let ord = mem.read_u16(pos + 2)?;
        let name = match ord {
            0x80 => "BUTTON",
            0x81 => "EDIT",
            0x82 => "STATIC",
            0x83 => "LISTBOX",
            0x84 => "SCROLLBAR",
            0x85 => "COMBOBOX",
            _ => "",
        };
        Ok((
            if name.is_empty() {
                format!("#{ord}")
            } else {
                name.into()
            },
            pos + 4,
        ))
    } else {
        let (s, next) = read_u16_str(mem, pos, end)?;
        pos = next;
        Ok((s, pos))
    }
}

pub(crate) fn parse_dialog(mem: &Memory, va: u32, size: u32) -> Result<DlgTemplate> {
    let end = va.saturating_add(size);
    if size < 18 {
        return Err("truncated DLGTEMPLATE".into());
    }
    let sig = mem.read_u16(va + 2)?;
    let is_ex = mem.read_u16(va)? == 1 && sig == 0xffff;
    let (style, ex_style, cdit, x, y, cx, cy, mut pos) = if is_ex {
        let ex_style = mem.read_u32(va + 8)?;
        let style = mem.read_u32(va + 12)?;
        let cdit = mem.read_u16(va + 16)? as usize;
        let x = mem.read_u16(va + 18)? as i16 as i32;
        let y = mem.read_u16(va + 20)? as i16 as i32;
        let cx = mem.read_u16(va + 22)? as i16 as i32;
        let cy = mem.read_u16(va + 24)? as i16 as i32;
        (style, ex_style, cdit, x, y, cx, cy, va + 26)
    } else {
        let style = mem.read_u32(va)?;
        let ex_style = mem.read_u32(va + 4)?;
        let cdit = mem.read_u16(va + 8)? as usize;
        let x = mem.read_u16(va + 10)? as i16 as i32;
        let y = mem.read_u16(va + 12)? as i16 as i32;
        let cx = mem.read_u16(va + 14)? as i16 as i32;
        let cy = mem.read_u16(va + 16)? as i16 as i32;
        (style, ex_style, cdit, x, y, cx, cy, va + 18)
    };
    let (_, next) = read_sz_or_ord(mem, pos, end)?; // menu
    pos = next;
    let (class, next) = read_sz_or_ord(mem, pos, end)?; // class
    pos = next;
    let (title, next) = read_u16_str(mem, pos, end)?;
    pos = next;
    if style & 0x40 != 0 {
        // DS_SETFONT
        if pos + 2 <= end {
            pos += 2; // point size
            if is_ex && pos + 4 <= end {
                pos += 4; // weight, italic, charset
            }
            let (_, next) = read_u16_str(mem, pos, end)?;
            pos = next;
        }
    }
    let dlu_x = |v: i32| (v * 6) / 4;
    let dlu_y = |v: i32| (v * 13) / 8;
    let mut controls = Vec::with_capacity(cdit);
    for _ in 0..cdit.min(256) {
        pos = align4(pos);
        if pos + (if is_ex { 24 } else { 18 }) > end {
            break;
        }
        let (c_style, _c_ex, rx, ry, rw, rh, cid, next) = if is_ex {
            let ex = mem.read_u32(pos + 4)?;
            let st = mem.read_u32(pos + 8)?;
            let cx = mem.read_u16(pos + 12)? as i16 as i32;
            let cy = mem.read_u16(pos + 14)? as i16 as i32;
            let cw = mem.read_u16(pos + 16)? as i16 as i32;
            let ch = mem.read_u16(pos + 18)? as i16 as i32;
            let id = mem.read_u32(pos + 20)?;
            (st, ex, cx, cy, cw, ch, id, pos + 24)
        } else {
            let st = mem.read_u32(pos)?;
            let ex = mem.read_u32(pos + 4)?;
            let cx = mem.read_u16(pos + 8)? as i16 as i32;
            let cy = mem.read_u16(pos + 10)? as i16 as i32;
            let cw = mem.read_u16(pos + 12)? as i16 as i32;
            let ch = mem.read_u16(pos + 14)? as i16 as i32;
            let id = mem.read_u16(pos + 16)? as u32;
            (st, ex, cx, cy, cw, ch, id, pos + 18)
        };
        pos = next;
        let (class, next) = read_sz_or_ord(mem, pos, end)?;
        pos = next;
        let (text, next) = read_sz_or_ord(mem, pos, end)?;
        pos = next;
        if pos + 2 <= end {
            let extra = mem.read_u16(pos)? as u32;
            pos = pos.saturating_add(2 + extra);
        }
        controls.push(DlgControl {
            class,
            id: cid,
            style: c_style | 0x4000_0000,
            rect: Rect::xywh(dlu_x(rx), dlu_y(ry), dlu_x(rw).max(1), dlu_y(rh).max(1)),
            text,
        });
    }
    Ok(DlgTemplate {
        style,
        ex_style,
        class,
        rect: Rect::xywh(dlu_x(x), dlu_y(y), dlu_x(cx).max(40), dlu_y(cy).max(30)),
        title,
        controls,
    })
}
