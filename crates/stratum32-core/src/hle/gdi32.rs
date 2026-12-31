use crate::{
    gdi::{Bitmap, Layout, Object, Rect, Storage},
    Machine, Result,
};

const SRCCOPY: u32 = 0x00cc0020;

pub(super) fn argc(name: &str) -> Option<u32> {
    Some(match name {
        "GetCharABCWidthsA" | "GetCharABCWidthsW" => 4,
        "GetGlyphOutlineA" | "GetGlyphOutlineW" => 7,
        "CreateFontA" | "CreateFontW" => 14,
        "GetObjectA"
        | "GetObjectW"
        | "AddFontResourceExA"
        | "AddFontResourceExW"
        | "RemoveFontResourceExA"
        | "RemoveFontResourceExW" => 3,
        "AddFontResourceA" | "AddFontResourceW" | "RemoveFontResourceA" | "RemoveFontResourceW" => {
            1
        }
        "GetStockObject"
        | "CreateSolidBrush"
        | "DeleteObject"
        | "CreateCompatibleDC"
        | "DeleteDC"
        | "CreateFontIndirectA"
        | "CreateFontIndirectW"
        | "CreatePalette"
        | "RealizePalette"
        | "GetLayout"
        | "GetMapMode"
        | "GetTextAlign"
        | "GetTextColor"
        | "GetBkColor"
        | "SaveDC"
        | "GetBkMode" => 1,
        "GetDeviceCaps"
        | "SetROP2"
        | "SetLayout"
        | "GetTextMetricsA"
        | "GetTextMetricsW"
        | "RestoreDC"
        | "SetGraphicsMode"
        | "GetDCOrgEx"
        | "SetSystemPaletteUse"
        | "ResizePalette"
        | "SelectObject"
        | "SetMapMode"
        | "SetTextAlign"
        | "SetTextColor"
        | "SetBkMode"
        | "SetBkColor"
        | "SetStretchBltMode"
        | "CreateHatchBrush" => 2,
        "CreatePen"
        | "FillRect"
        | "LineTo"
        | "CreateCompatibleBitmap"
        | "GetPixel"
        | "SelectPalette"
        | "GetTextFaceA"
        | "GetTextFaceW"
        | "LPtoDP"
        | "DPtoLP"
        | "ModifyWorldTransform"
        | "TranslateCharsetInfo" => 3,
        "EnumFontsA" | "EnumFontsW" | "CreateICW" | "SetBrushOrgEx" | "SetWindowOrgEx"
        | "SetViewportOrgEx" => 4,
        "MoveToEx"
        | "SetPixel"
        | "GetTextExtentPoint32A"
        | "GetTextExtentPointA"
        | "GetTextExtentPoint32W"
        | "GetTextExtentPointW"
        | "CreateRectRgn"
        | "CombineRgn"
        | "GetPaletteEntries"
        | "SetPaletteEntries"
        | "GetSystemPaletteEntries" => 4,
        "TextOutA"
        | "TextOutW"
        | "Rectangle"
        | "Ellipse"
        | "SetRectRgn"
        | "EnumFontFamiliesExA"
        | "EnumFontFamiliesExW" => 5,
        "CreateDIBSection" | "PatBlt" | "CreateDIBitmap" => 6,
        "GetDIBits" => 7,
        "ExtTextOutA" | "ExtTextOutW" => 8,
        "BitBlt" => 9,
        "StretchBlt" => 11,
        "SetDIBitsToDevice" => 12,
        "StretchDIBits" => 13,
        _ => return None,
    })
}

fn font_style(log: &[u8; 60]) -> (u32, bool) {
    let size = i32::from_le_bytes(log[..4].try_into().unwrap())
        .unsigned_abs()
        .clamp(1, 256);
    (
        size,
        i32::from_le_bytes(log[16..20].try_into().unwrap()) >= 600,
    )
}

fn advance(font: &fontdue::Font, height: u32, text: &str) -> u32 {
    text.chars()
        .map(|c| font.metrics(c, height as f32).advance_width)
        .sum::<f32>()
        .ceil() as u32
}

// TEXTMETRIC and GLYPHMETRICS must refer to the same baseline.
fn ascent(font: &fontdue::Font, size: u32) -> i32 {
    font.horizontal_line_metrics(size as f32)
        .map_or((size * 4 / 5) as i32, |line| line.ascent.ceil() as i32)
        .clamp(0, size as i32)
}

// Clip each glyph to the same bounded mask used by the host rasterizer.
fn font_mask(font: &fontdue::Font, height: u32, text: &str) -> Option<Vec<u8>> {
    let size = height as f32;
    let baseline = i64::from(ascent(font, height));
    let width = advance(font, height, text).clamp(1, 4096) as usize;
    let mut mask = vec![0u8; width * height as usize];
    let mut x = 0f32;
    for c in text.chars() {
        if x >= width as f32 {
            break;
        }
        let m = font.metrics(c, size);
        if m.width > 1024 || m.height > 1024 || font.lookup_glyph_index(c) == 0 {
            return None;
        }
        let left = x.round() as i64 + i64::from(m.xmin);
        let top = baseline - i64::from(m.ymin) - m.height as i64;
        let (_, pixels) = font.rasterize(c, size);
        for row in 0..m.height {
            let y = top + row as i64;
            if !(0..height as i64).contains(&y) {
                continue;
            }
            for col in 0..m.width {
                let dest = left + col as i64;
                if (0..width as i64).contains(&dest) {
                    let a = &mut mask[y as usize * width + dest as usize];
                    *a = (*a).max(pixels[row * m.width + col]);
                }
            }
        }
        x += m.advance_width;
    }
    Some(mask)
}

// GDI maps guest face names onto private fonts or the host's fallback.
// Enumerate that mapped family using a guest-owned callback frame.
pub(super) fn enum_family(m: &mut Machine, name: &str, a: &[u32]) -> Result<crate::bridge::Action> {
    use crate::bridge::Action;
    if a[1] == 0 || a[2] == 0 || a[4] != 0 {
        return Ok(Action::Return(0));
    }
    m.graphics.dc(a[0])?;
    let wide = name.ends_with('W');
    let size = if wide { 92 } else { 60 };
    let mut log = m.memory.bytes(a[1], size)?.to_vec();
    log[size - if wide { 2 } else { 1 }..].fill(0);
    if log[28] == 0 && (!wide || log[29] == 0) {
        log[28..].fill(0);
        for (i, b) in b"System".iter().enumerate() {
            log[28 + i * if wide { 2 } else { 1 }] = *b;
        }
    }
    let p = m.heap.alloc(&mut m.memory, 512, true)?;
    if p == 0 {
        return Ok(Action::Return(0));
    }
    m.memory.write(p, &log)?;
    m.memory.write(p + size as u32, &log[28..])?;
    let metrics = if wide {
        "GetTextMetricsW"
    } else {
        "GetTextMetricsA"
    };
    invoke(m, metrics, &[a[0], p + 384])?;
    Ok(Action::Callback {
        addr: a[2],
        args: [p, p + 384, 4, a[3]],
        finish: |m, args, result| {
            m.heap.free(args[0]);
            Ok(result)
        },
    })
}

pub(super) fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<u32> {
    let g = &mut m.graphics;
    let h = a[0];
    match name {
        "AddFontResourceA"
        | "AddFontResourceW"
        | "RemoveFontResourceA"
        | "RemoveFontResourceW"
        | "AddFontResourceExA"
        | "AddFontResourceExW"
        | "RemoveFontResourceExA"
        | "RemoveFontResourceExW" => {
            let flags = a.get(1).copied().unwrap_or(0);
            if h == 0 || flags & !0x30 != 0 || a.get(2).copied().unwrap_or(0) != 0 {
                return Ok(0);
            }
            let path = m.vfs.resolve(&m.memory.string(h, name.ends_with('W'))?);
            let key = (path, flags);
            if name.starts_with("Remove") {
                let Some((_, refs)) = g.fonts.get_mut(&key) else {
                    return Ok(0);
                };
                *refs -= 1;
                if *refs == 0 {
                    g.fonts.remove(&key);
                }
                return Ok(1);
            }
            if let Some((_, refs)) = g.fonts.get_mut(&key) {
                *refs = refs.saturating_add(1);
                return Ok(1);
            }
            let Some(bytes) = m.vfs.get(&key.0) else {
                return Ok(0);
            };
            if bytes.len() > 32 << 20 || g.fonts.len() >= 64 {
                return Ok(0);
            }
            // One face per resource, local to this guest process.
            let Ok(font) = fontdue::Font::from_bytes(bytes, Default::default()) else {
                return Ok(0);
            };
            g.fonts.insert(key, (font, 1));
            Ok(1)
        }
        "CreateFontA" | "CreateFontW" => {
            let mut font = [0; 60];
            for (dst, value) in font[..20].as_chunks_mut::<4>().0.iter_mut().zip(a) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            for (dst, value) in font[20..28].iter_mut().zip(&a[5..13]) {
                *dst = *value as u8;
            }
            if a[13] != 0 {
                if name.ends_with('W') {
                    let s = m.memory.string(a[13], true)?;
                    for (dst, b) in font[28..59].iter_mut().zip(s.bytes()) {
                        *dst = b;
                    }
                } else {
                    for i in 0..31 {
                        let b = m.memory.read_u8(a[13] + i)?;
                        if b == 0 {
                            break;
                        }
                        font[28 + i as usize] = b;
                    }
                }
            }
            g.create(Object::Font(font))
        }
        "CreateFontIndirectA" | "CreateFontIndirectW" => {
            let sz = if name.ends_with('W') { 92 } else { 60 };
            let mut font = [0u8; 60];
            let src = m.memory.bytes(h, sz)?;
            font[..28].copy_from_slice(&src[..28]);
            if name.ends_with('W') {
                for i in 0..31 {
                    let u = u16::from_le_bytes([src[28 + i * 2], src[29 + i * 2]]);
                    if u == 0 {
                        break;
                    }
                    font[28 + i] = u as u8;
                }
            } else {
                font[28..60].copy_from_slice(&src[28..60]);
            }
            g.create(Object::Font(font))
        }
        "GetObjectA" | "GetObjectW" => {
            if let Some(bmp) = g.bitmap(h) {
                if a[2] == 0 {
                    return Ok(24);
                }
                let mut out = [0u8; 24];
                out[4..8].copy_from_slice(&bmp.layout.width.to_le_bytes());
                out[8..12].copy_from_slice(&bmp.layout.height.to_le_bytes());
                out[12..16].copy_from_slice(&(bmp.layout.width * 4).to_le_bytes());
                out[16..18].copy_from_slice(&1u16.to_le_bytes());
                out[18..20].copy_from_slice(&32u16.to_le_bytes());
                let n = a[1].min(24) as usize;
                m.memory.write(a[2], &out[..n])?;
                return Ok(n as u32);
            }
            let Some(font) = g.font(h) else { return Ok(0) };
            let max = if name.ends_with('W') { 92 } else { 60 };
            if a[2] == 0 {
                return Ok(max);
            }
            if name.ends_with('W') {
                let mut out = [0u8; 92];
                out[..28].copy_from_slice(&font[..28]);
                for i in 0..31 {
                    out[28 + i * 2] = font[28 + i];
                }
                let n = a[1].min(92) as usize;
                m.memory.write(a[2], &out[..n])?;
                Ok(n as u32)
            } else {
                let n = a[1].min(60);
                m.memory.write(a[2], &font[..n as usize])?;
                Ok(n)
            }
        }
        "GetDeviceCaps" => Ok(match a[1] {
            2 => 2,                          // DT_RASDISPLAY
            8 | 118 => m.display.current.w,  // HORZRES / DESKTOPHORZRES
            10 | 117 => m.display.current.h, // VERTRES / DESKTOPVERTRES
            12 => m.display.current.bpp,     // BITSPIXEL
            116 => 60,                       // VREFRESH
            14 => 1,                         // PLANES
            24 => 256,                       // NUMCOLORS
            38 => 0,                         // RASTERCAPS
            88 | 90 => 96,                   // LOGPIXELSX / LOGPIXELSY
            104 => 256,                      // SIZEPALETTE
            106 => 20,                       // NUMRESERVED
            108 => 24,                       // COLORRES
            _ => 0,
        }),
        "GetTextColor" => Ok(g.dc(h)?.text),
        "GetBkColor" => Ok(g.dc(h)?.background),
        "GetBkMode" => Ok(g.dc(h)?.mode),
        "SaveDC" => {
            let dc = g.dc(h)?;
            let stack = g.dc_stack.entry(h).or_default();
            stack.push(dc);
            Ok(stack.len() as u32)
        }
        "RestoreDC" => {
            let idx = a[1] as i32;
            let Some(stack) = g.dc_stack.get_mut(&h) else {
                return Ok(0);
            };
            let pos = if idx < 0 {
                stack.len().checked_sub((-idx) as usize)
            } else if idx > 0 && (idx as usize) <= stack.len() {
                Some(idx as usize - 1)
            } else {
                None
            };
            let Some(pos) = pos else {
                return Ok(0);
            };
            let saved = stack[pos];
            stack.truncate(pos);
            g.dcs.insert(h, saved);
            Ok(1)
        }
        "SetGraphicsMode" => Ok(1), // GM_COMPATIBLE
        "ModifyWorldTransform" => Ok(0),
        "SetWindowOrgEx" => {
            let dc = g.dcs.get_mut(&h).ok_or("invalid HDC")?;
            let prev = dc.win_org;
            dc.win_org = (a[1] as i32, a[2] as i32);
            if a[3] != 0 {
                m.memory.write_u32(a[3], prev.0 as u32)?;
                m.memory.write_u32(a[3] + 4, prev.1 as u32)?;
            }
            Ok(1)
        }
        "SetViewportOrgEx" => {
            let dc = g.dcs.get_mut(&h).ok_or("invalid HDC")?;
            let prev = dc.vp_org;
            dc.vp_org = (a[1] as i32, a[2] as i32);
            if a[3] != 0 {
                m.memory.write_u32(a[3], prev.0 as u32)?;
                m.memory.write_u32(a[3] + 4, prev.1 as u32)?;
            }
            Ok(1)
        }
        "GetMapMode" | "SetMapMode" => {
            g.dc(h)?;
            Ok(u32::from(name == "GetMapMode" || a[1] == 1)) // MM_TEXT
        }
        "LPtoDP" | "DPtoLP" => {
            let dc = g.dc(h)?;
            let (to, from) = if name == "LPtoDP" {
                (dc.vp_org, dc.win_org)
            } else {
                (dc.win_org, dc.vp_org)
            };
            let dx = to.0.wrapping_sub(from.0);
            let dy = to.1.wrapping_sub(from.1);
            let count = (a[2] as i32).max(0) as u32;
            for i in 0..count {
                let p = a[1] + i * 8;
                let x = m.memory.read_u32(p)? as i32;
                let y = m.memory.read_u32(p + 4)? as i32;
                m.memory.write_u32(p, x.wrapping_add(dx) as u32)?;
                m.memory.write_u32(p + 4, y.wrapping_add(dy) as u32)?;
            }
            Ok(1)
        }
        "GetTextMetricsA" => {
            let dc = g.dc(h)?;
            let fh = g
                .font(dc.font)
                .map_or(13i32, |f| {
                    i32::from_le_bytes(f[0..4].try_into().unwrap()).saturating_abs()
                })
                .clamp(6, 256);
            let ascent = g
                .private_face(dc.font)
                .map_or((fh * 4) / 5, |(face, px)| ascent(face, px));
            let descent = fh - ascent;
            m.memory.bytes_mut(a[1], 56)?.fill(0);
            m.memory.write_u32(a[1], fh as u32)?; // tmHeight
            m.memory.write_u32(a[1] + 4, ascent as u32)?; // tmAscent
            m.memory.write_u32(a[1] + 8, descent as u32)?; // tmDescent
            m.memory.write_u32(a[1] + 20, (fh / 2).max(4) as u32)?; // tmAveCharWidth
            m.memory.write_u32(a[1] + 24, fh.max(6) as u32)?; // tmMaxCharWidth
            m.memory.write_u32(a[1] + 28, 400)?; // tmWeight
            m.memory.write_u32(a[1] + 36, 96)?; // tmDigitizedAspectX
            m.memory.write_u32(a[1] + 40, 96)?; // tmDigitizedAspectY
            m.memory.write_u8(a[1] + 45, 255)?; // tmLastChar
            m.memory.write_u8(a[1] + 46, b' ')?; // tmDefaultChar
            m.memory.write_u8(a[1] + 47, b' ')?; // tmBreakChar
            Ok(1)
        }
        "SetROP2" => Ok(13), // R2_COPYPEN
        "GetLayout" | "SetLayout" => Ok(0),
        "GetDCOrgEx" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
                m.memory.write_u32(a[1] + 4, 0)?;
            }
            Ok(1)
        }
        "SetBrushOrgEx" => {
            if a[3] != 0 {
                m.memory.write_u32(a[3], 0)?;
                m.memory.write_u32(a[3] + 4, 0)?;
            }
            Ok(1)
        }
        "SetPixel" => {
            let color = a[3] & 0xffffff;
            g.paint(&mut m.memory, h)?
                .fill(Rect::xywh(a[1] as i32, a[2] as i32, 1, 1), color);
            Ok(color)
        }
        "GetPixel" => {
            let (layout, data) = g.snapshot(&m.memory, h)?;
            let (x, y) = (a[1] as i32, a[2] as i32);
            if x < 0 || y < 0 || x >= layout.width || y >= layout.height {
                return Ok(u32::MAX);
            }
            let off = (y as usize * layout.width as usize + x as usize) * 4;
            if off + 3 <= data.len() {
                Ok(data[off] as u32
                    | ((data[off + 1] as u32) << 8)
                    | ((data[off + 2] as u32) << 16))
            } else {
                Ok(0)
            }
        }
        "PatBlt" => {
            let dc = g.dc(h)?;
            let rect = Rect::xywh(a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32);
            let brush = match a[5] {
                0x0000_0042 => Some(0u32),        // BLACKNESS
                0x00ff_0062 => Some(0x00ff_ffff), // WHITENESS
                _ => g.brush(dc.brush)?,
            };
            if let Some(c) = brush {
                g.paint(&mut m.memory, h)?.fill(rect, c);
            }
            Ok(1)
        }
        "StretchBlt" => {
            let (layout, data) = g.snapshot(&m.memory, a[5])?;
            g.paint(&mut m.memory, h)?.blit(
                [a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32],
                [a[6] as i32, a[7] as i32, a[8] as i32, a[9] as i32],
                layout,
                &data,
            )?;
            Ok(1)
        }
        "GetTextMetricsW" => {
            let p = a[1];
            m.memory.bytes_mut(p, 60)?.fill(0);
            m.memory.write_u32(p, 13)?; // tmHeight
            m.memory.write_u32(p + 4, 11)?; // tmAscent
            m.memory.write_u32(p + 8, 2)?; // tmDescent
            m.memory.write_u32(p + 20, 7)?; // tmAveCharWidth
            m.memory.write_u32(p + 24, 14)?; // tmMaxCharWidth
            Ok(1)
        }
        "GetTextExtentPoint32A"
        | "GetTextExtentPointA"
        | "GetTextExtentPoint32W"
        | "GetTextExtentPointW" => {
            let wide = name.ends_with('W');
            let len = a[2] as usize;
            let text = m.memory.string(a[1], wide)?;
            let sub: String = text.chars().take(len).collect();
            let (w, height) =
                if let Some((font, size)) = g.dcs.get(&h).and_then(|dc| g.private_face(dc.font)) {
                    (advance(font, size, &sub), size)
                } else {
                    (crate::classic::font::measure(&sub) as u32, 13)
                };
            m.memory.write_u32(a[3], w)?;
            m.memory.write_u32(a[3] + 4, height)?;
            Ok(1)
        }
        "GetCharABCWidthsA" | "GetCharABCWidthsW" => {
            let dc = g.dc(h)?;
            if a[2] < a[1] || a[2] > 65535 || a[3] == 0 {
                return Ok(0);
            }
            let private = g.private_face(dc.font);
            let cell = if private.is_none() {
                g.rasterize.zip(g.font(dc.font)).map(|(render, log)| {
                    let (height, bold) = font_style(log);
                    (render("M", height, bold).len() / height as usize) as i32
                })
            } else {
                None
            };
            let out = m.memory.bytes_mut(a[3], (a[2] - a[1] + 1) as usize * 12)?;
            for (code, abc) in (a[1]..=a[2]).zip(out.as_chunks_mut::<12>().0) {
                let c = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
                let (left, width, adv) = if let Some((f, height)) = private {
                    let glyph = f.metrics(c, height as f32);
                    (
                        glyph.xmin,
                        glyph.width as i32,
                        glyph.advance_width.round() as i32,
                    )
                } else {
                    let width = cell.unwrap_or_else(|| crate::classic::font::advance(c));
                    (0, width, width)
                };
                abc[..4].copy_from_slice(&left.to_le_bytes());
                abc[4..8].copy_from_slice(&width.to_le_bytes());
                abc[8..].copy_from_slice(&(adv - left - width).to_le_bytes());
            }
            Ok(1)
        }
        "GetGlyphOutlineA" | "GetGlyphOutlineW" => {
            let dc = g.dc(h)?;
            let format = a[2] & !0x100; // GGO_UNHINTED
            if !matches!(format, 0 | 4..=6)
                || a[3] == 0
                || a[6] == 0
                || m.memory.bytes(a[6], 16)? != [0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]
            {
                return Ok(u32::MAX);
            }
            let Some(c) = char::from_u32(a[1]) else {
                return Ok(u32::MAX);
            };
            let (width, height, left, top, advance, pixels) =
                if let Some((face, px)) = g.private_face(dc.font) {
                    let gm = face.metrics(c, px as f32);
                    if gm.width > 1024 || gm.height > 1024 || face.lookup_glyph_index(c) == 0 {
                        return Ok(u32::MAX);
                    }
                    let baseline = ascent(face, px);
                    let top = gm.ymin + gm.height as i32;
                    let skip = (top - baseline).max(0) as usize;
                    let bottom = (baseline - px as i32 - gm.ymin).max(0) as usize;
                    let rows = gm.height.saturating_sub(skip + bottom);
                    let start = skip.min(gm.height) * gm.width;
                    let pixels = face.rasterize(c, px as f32).1;
                    (
                        gm.width,
                        rows,
                        gm.xmin,
                        top.min(baseline),
                        gm.advance_width.round() as i32,
                        pixels[start..start + rows * gm.width].to_vec(),
                    )
                } else if let (Some(render), Some(log)) = (g.rasterize, g.font(dc.font)) {
                    let (size, bold) = font_style(log);
                    let pixels = render(&c.to_string(), size, bold);
                    let width = pixels.len() / size as usize;
                    (
                        width,
                        size as usize,
                        0,
                        (size * 4 / 5) as i32,
                        width as i32,
                        pixels,
                    )
                } else {
                    return Ok(u32::MAX);
                };
            let stride = width.next_multiple_of(4);
            let bytes = if format == 0 {
                0
            } else {
                (stride * height) as u32
            };
            let metrics = m.memory.bytes_mut(a[3], 20)?;
            for (dst, n) in metrics.as_chunks_mut::<4>().0.iter_mut().zip([
                width as i32,
                height as i32,
                left,
                top,
                advance & 0xffff,
            ]) {
                dst.copy_from_slice(&n.to_le_bytes());
            }
            if bytes != 0 && a[4] != 0 && a[5] != 0 {
                if a[4] < bytes {
                    return Ok(u32::MAX);
                }
                let dst = m.memory.bytes_mut(a[5], bytes as usize)?;
                dst.fill(0);
                let scale = 1u32 << ((format - 3) * 2);
                for (row, src) in dst.chunks_exact_mut(stride).zip(pixels.chunks_exact(width)) {
                    for (v, alpha) in row.iter_mut().zip(src) {
                        *v = ((u32::from(*alpha) * scale + 127) / 255) as u8;
                    }
                }
            }
            Ok(bytes)
        }
        "ExtTextOutA" | "ExtTextOutW" => {
            let dc = g.dc(h)?;
            if a[4] != 0 && a[3] & 2 != 0 {
                let r = Rect::read(&m.memory, a[4])?;
                g.paint(&mut m.memory, h)?.fill(r, dc.background);
            }
            if a[5] != 0 && a[6] > 0 {
                return invoke(
                    m,
                    if name.ends_with('W') {
                        "TextOutW"
                    } else {
                        "TextOutA"
                    },
                    &[h, a[1], a[2], a[5], a[6]],
                );
            }
            Ok(1)
        }
        "CreateRectRgn" => Ok(0x4900_0001),
        "SetRectRgn" => Ok(1),
        "CombineRgn" => Ok(2), // SIMPLEREGION
        "CreatePalette" => {
            let num = m.memory.read_u16(h + 2)? as usize;
            let mut entries = Vec::with_capacity(num.max(256));
            for i in 0..num.min(256) {
                let off = h + 4 + i as u32 * 4;
                let r = m.memory.read_u8(off)?;
                let gg = m.memory.read_u8(off + 1)?;
                let b = m.memory.read_u8(off + 2)?;
                entries.push([r, gg, b, 255]);
            }
            entries.resize(256, [0, 0, 0, 255]);
            let id = 0x4a00_0000 | (g.palettes.len() as u32 + 1);
            g.palettes.insert(id, entries);
            Ok(id)
        }
        "SelectPalette" => {
            let prev = g.selected_palette.insert(h, a[1]).unwrap_or(a[1]);
            Ok(prev)
        }
        "SetPaletteEntries" => {
            let start = a[1] as usize;
            let count = a[2] as usize;
            let mut new_entries = Vec::with_capacity(count);
            for i in 0..count {
                let off = a[3] + i as u32 * 4;
                let r = m.memory.read_u8(off)?;
                let gg = m.memory.read_u8(off + 1)?;
                let b = m.memory.read_u8(off + 2)?;
                new_entries.push([r, gg, b, 255]);
            }
            if let Some(pal) = g.palettes.get_mut(&h) {
                for (i, e) in new_entries.into_iter().enumerate() {
                    if let Some(slot) = pal.get_mut(start + i) {
                        *slot = e;
                    }
                }
            }
            Ok(count as u32)
        }
        "GetPaletteEntries" => {
            let start = a[1] as usize;
            let count = a[2] as usize;
            if let Some(pal) = g.palettes.get(&h).cloned() {
                for i in 0..count {
                    let e = pal.get(start + i).copied().unwrap_or([0, 0, 0, 255]);
                    if a[3] != 0 {
                        m.memory
                            .write(a[3] + i as u32 * 4, &[e[0], e[1], e[2], 0])?;
                    }
                }
            }
            Ok(count as u32)
        }
        "RealizePalette" | "ResizePalette" | "GetSystemPaletteEntries" => Ok(0),
        "SetSystemPaletteUse" | "SetStretchBltMode" => Ok(1),
        "GetDIBits" => Ok(0),
        "CreateICW" => g.create_dc(true, None),
        "CreateDIBitmap" => {
            let w = m.memory.read_u32(a[1] + 4)? as i32;
            let hgt = (m.memory.read_u32(a[1] + 8)? as i32).abs().max(1);
            g.create(Object::Bitmap(Bitmap::host(w.max(1), hgt)?))
        }
        "GetStockObject" => g.stock(h),
        "CreateSolidBrush" => g.create(Object::Brush(Some(h & 0xffffff))),
        "CreateHatchBrush" => g.create(Object::Brush(Some(a[1] & 0xffffff))),
        "CreatePen" => {
            let color = match h {
                0 | 6 => Some(a[2] & 0xffffff),
                5 => None,
                _ => return Err(format!("unsupported pen style {h}")),
            };
            if a[1] > 32 {
                return Err("pen width exceeds 32".into());
            }
            g.create(Object::Pen(color, a[1].max(1) as i32))
        }
        "SelectObject" => g.select(h, a[1]),
        "DeleteObject" => {
            let Some(obj) = g.delete(h) else { return Ok(0) };
            if let Object::Bitmap(Bitmap {
                data: Storage::Guest(p),
                ..
            }) = obj
            {
                m.heap.free(p);
            }
            Ok(1)
        }
        "FillRect" => {
            let rect = Rect::read(&m.memory, a[1])?;
            g.fill_rect(&mut m.memory, h, rect, a[2])
        }
        "Rectangle" => {
            let dc = g.dc(h)?;
            let brush = g.brush(dc.brush)?;
            let (pen, width) = g.pen(dc.pen)?;
            let rect = Rect::new(a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32);
            g.paint(&mut m.memory, h)?
                .rectangle(rect, brush, pen, width);
            Ok(1)
        }
        "Ellipse" => {
            let dc = g.dc(h)?;
            let brush = g.brush(dc.brush)?;
            let (pen, width) = g.pen(dc.pen)?;
            let rect = Rect::new(a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32);
            g.paint(&mut m.memory, h)?.ellipse(rect, brush, pen, width);
            Ok(1)
        }
        "MoveToEx" | "LineTo" => {
            let dc = g.dc(h)?;
            let end = (a[1] as i32, a[2] as i32);
            if name == "MoveToEx" {
                if a[3] != 0 {
                    m.memory.write_u32(a[3], dc.pos.0 as u32)?;
                    m.memory.write_u32(a[3] + 4, dc.pos.1 as u32)?;
                }
            } else {
                let (pen, w) = g.pen(dc.pen)?;
                if let Some(c) = pen {
                    g.paint(&mut m.memory, h)?.line(dc.pos, end, c, w)?;
                }
            }
            g.dcs.get_mut(&h).unwrap().pos = end;
            Ok(1)
        }
        "TextOutA" | "TextOutW" => {
            let dc = g.dc(h)?;
            if a[4] > 65536 {
                return Err("invalid TextOut length".into());
            }
            let len = a[4] as usize;
            let text = if name == "TextOutW" {
                let units = m
                    .memory
                    .bytes(a[3], len * 2)?
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|s| u16::from_le_bytes([s[0], s[1]]))
                    .collect::<Vec<_>>();
                String::from_utf16_lossy(&units)
            } else {
                encoding_rs::SHIFT_JIS
                    .decode(m.memory.bytes(a[3], len)?)
                    .0
                    .into_owned()
            };
            let bg = (dc.mode == 2).then_some(dc.background);
            let (x, y) = if dc.text_align & 1 != 0 {
                let width = if let Some((font, height)) = g.private_face(dc.font) {
                    advance(font, height, &text) as i32
                } else {
                    crate::classic::font::measure(&text)
                };
                g.dcs.get_mut(&h).unwrap().pos.0 = dc.pos.0.saturating_add(width);
                dc.pos
            } else {
                (a[1] as i32, a[2] as i32)
            };
            let fixed = dc.font == g.stock(16)? || dc.font == g.stock(10)?;
            if dc.font >= 0x41000000 && !text.is_empty() {
                if let Some(font) = g.font(dc.font) {
                    let (height, bold) = font_style(font);
                    let mask = g
                        .private_face(dc.font)
                        .and_then(|(face, size)| font_mask(face, size, &text))
                        .or_else(|| g.rasterize.map(|render| render(&text, height, bold)));
                    if let Some(mask) = mask {
                        let width = (mask.len() / height as usize) as i32;
                        let area = Rect::new(
                            x,
                            y,
                            x.saturating_add(width),
                            y.saturating_add(height as i32),
                        );
                        g.paint(&mut m.memory, h)?.glyphs(area, &mask, dc.text, bg);
                        return Ok(1);
                    }
                }
            }
            let mut p = g.paint(&mut m.memory, h)?;
            if fixed {
                p.text(x, y, &text, dc.text, bg);
            } else if x.unsigned_abs() <= 1_000_000 && y.unsigned_abs() <= 1_000_000 {
                if let Some(c) = bg {
                    p.bar(x, y, crate::classic::font::measure(&text), 13, c);
                }
                p.label(x, y + 1, &text, dc.text, false);
            }
            Ok(1)
        }
        "GetTextAlign" => Ok(g.dc(h)?.text_align),
        "SetTextAlign" | "SetTextColor" | "SetBkColor" | "SetBkMode" => {
            let dc = g.dcs.get_mut(&h).ok_or("invalid HDC")?;
            let field = match name {
                "SetTextAlign" => &mut dc.text_align,
                "SetTextColor" => &mut dc.text,
                "SetBkColor" => &mut dc.background,
                _ if matches!(a[1], 1 | 2) => &mut dc.mode,
                _ => return Ok(0),
            };
            Ok(std::mem::replace(field, a[1]))
        }
        "CreateCompatibleDC" => {
            if h != 0 {
                g.dc(h)?;
            }
            g.create_dc(true, None)
        }
        "DeleteDC" => Ok(g.release(h, true) as u32),
        "CreateCompatibleBitmap" => {
            g.dc(h)?;
            g.create(Object::Bitmap(Bitmap::host(
                (a[1] as i32).max(1),
                (a[2] as i32).max(1),
            )?))
        }
        "GetTextFaceA" | "GetTextFaceW" => {
            let face = "System";
            if name.ends_with('W') {
                let units: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
                let n = units.len().min(a[1] as usize);
                for (i, u) in units[..n].iter().enumerate() {
                    m.memory.write_u16(a[2] + i as u32 * 2, *u)?;
                }
                Ok(n.saturating_sub(1) as u32)
            } else {
                crate::win::copy_a(m, face, a[2], a[1])
            }
        }
        "EnumFontsA" | "EnumFontsW" => Ok(1),
        "TranslateCharsetInfo" => {
            let (src, out, flags) = (a[0], a[1], a[2]);
            if out == 0 {
                return Ok(0);
            }
            let (charset, cp, fs0) = match flags {
                1 => match src & 0xff {
                    128 => (128u32, 932u32, 0x0002_0000u32), // SHIFTJIS
                    129 => (129, 949, 0x0008_0000),          // HANGEUL
                    134 => (134, 936, 0x0004_0000),          // GB2312
                    136 => (136, 950, 0x0010_0000),          // CHINESEBIG5
                    204 => (204, 1251, 0x0000_0004),         // RUSSIAN
                    238 => (238, 1250, 0x0000_0002),         // EASTEUROPE
                    161 => (161, 1253, 0x0000_0008),         // GREEK
                    162 => (162, 1254, 0x0000_0010),         // TURKISH
                    177 => (177, 1255, 0x0000_0020),         // HEBREW
                    178 => (178, 1256, 0x0000_0040),         // ARABIC
                    186 => (186, 1257, 0x0000_0080),         // BALTIC
                    _ => (0, 1252, 0x0000_0001),             // ANSI
                },
                2 => match src {
                    932 => (128, 932, 0x0002_0000),
                    936 => (134, 936, 0x0004_0000),
                    949 => (129, 949, 0x0008_0000),
                    950 => (136, 950, 0x0010_0000),
                    1250 => (238, 1250, 0x0000_0002),
                    1251 => (204, 1251, 0x0000_0004),
                    1253 => (161, 1253, 0x0000_0008),
                    1254 => (162, 1254, 0x0000_0010),
                    1255 => (177, 1255, 0x0000_0020),
                    1256 => (178, 1256, 0x0000_0040),
                    1257 => (186, 1257, 0x0000_0080),
                    _ => (0, 1252, 0x0000_0001),
                },
                _ => (0, 1252, 0x0000_0001),
            };
            m.memory.bytes_mut(out, 32)?.fill(0);
            m.memory.write_u32(out, charset)?;
            m.memory.write_u32(out + 4, cp)?;
            m.memory.write_u32(out + 24, fs0)?;
            Ok(1)
        }
        "CreateDIBSection" => {
            if h != 0 {
                g.dc(h)?;
            }
            if a[2] != 0 || a[4] != 0 || a[5] != 0 {
                return Err("expected RGB DIB without a file mapping".into());
            }
            let layout = Layout::dib(&m.memory, a[1])?;
            m.memory.write_u32(a[3], 0)?;
            let ptr = m.heap.alloc(&mut m.memory, layout.size() as u32, true)?;
            if ptr == 0 {
                return Ok(0);
            }
            let bitmap = Bitmap {
                layout,
                data: Storage::Guest(ptr),
                dirty: None,
            };
            let id = match g.create(Object::Bitmap(bitmap)) {
                Ok(v) => v,
                Err(e) => {
                    m.heap.free(ptr);
                    return Err(e);
                }
            };
            m.memory.write_u32(a[3], ptr)?;
            Ok(id)
        }
        "BitBlt" => {
            let (dx, dy, w, height) = (a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32);
            let rop = a[8];
            if rop == 0x42 {
                // BLACKNESS
                g.paint(&mut m.memory, h)?
                    .fill(Rect::xywh(dx, dy, w, height), 0);
                return Ok(1);
            }
            if rop == 0x00ff_0062 {
                // WHITENESS
                g.paint(&mut m.memory, h)?
                    .fill(Rect::xywh(dx, dy, w, height), 0x00ff_ffff);
                return Ok(1);
            }
            if rop == 0x00f0_0021 {
                // PATCOPY
                let dc = g.dc(h)?;
                if let Some(c) = g.brush(dc.brush)? {
                    g.paint(&mut m.memory, h)?
                        .fill(Rect::xywh(dx, dy, w, height), c);
                }
                return Ok(1);
            }
            if !matches!(rop, SRCCOPY | 0x00ee_0086 | 0x0088_00c6 | 0x0066_0046) {
                return Err(format!("unsupported raster operation {rop:#x}"));
            }
            let (layout, data) = g.snapshot(&m.memory, a[5])?;
            g.paint(&mut m.memory, h)?.blit(
                [dx, dy, w, height],
                [a[6] as i32, a[7] as i32, w, height],
                layout,
                &data,
            )?;
            Ok(1)
        }
        "StretchDIBits" | "SetDIBitsToDevice" => {
            let stretch = name == "StretchDIBits";
            if !matches!(a[11], 0 | 1) || (stretch && a[12] != SRCCOPY) {
                return Err("expected RGB/PAL colors and SRCCOPY".into());
            }
            let pal_colors = a[11] == 1;
            let bmi = a[10];
            let hdr_sz = m.memory.read_u32(bmi)?;
            let bits = if hdr_sz == 12 {
                m.memory.read_u16(bmi + 10)?
            } else {
                m.memory.read_u16(bmi + 14)?
            };
            if matches!(bits, 1 | 4 | 8) {
                let (w, raw_h, clr_used, entry_sz) = if hdr_sz == 12 {
                    (
                        m.memory.read_u16(bmi + 4)? as i32,
                        m.memory.read_u16(bmi + 6)? as i32,
                        0usize,
                        3usize,
                    )
                } else {
                    (
                        m.memory.read_u32(bmi + 4)? as i32,
                        m.memory.read_u32(bmi + 8)? as i32,
                        m.memory.read_u32(bmi + 32)? as usize,
                        4usize,
                    )
                };
                let top_down = raw_h < 0;
                let hgt = raw_h.abs();
                let pal_count = if clr_used != 0 {
                    clr_used.min(256)
                } else {
                    1 << bits
                };
                let mut pal = Vec::with_capacity(pal_count);
                if pal_colors {
                    let hpal = g
                        .selected_palette
                        .get(&h)
                        .copied()
                        .or_else(|| g.palettes.keys().next().copied());
                    let active = hpal.and_then(|hp| g.palettes.get(&hp));
                    for i in 0..pal_count {
                        let idx = m.memory.read_u16(bmi + hdr_sz + i as u32 * 2)? as usize;
                        pal.push(
                            active
                                .and_then(|p| p.get(idx))
                                .copied()
                                .unwrap_or([i as u8, i as u8, i as u8, 255]),
                        );
                    }
                } else {
                    for i in 0..pal_count {
                        let off = bmi + hdr_sz + (i * entry_sz) as u32;
                        let b = m.memory.read_u8(off)?;
                        let gg = m.memory.read_u8(off + 1)?;
                        let r = m.memory.read_u8(off + 2)?;
                        pal.push([r, gg, b, 255u8]);
                    }
                }
                let buf_h = if !stretch && a[8] > 0 && (a[8] as i32) < hgt {
                    a[8] as i32
                } else {
                    hgt
                };
                let stride = (w as usize * bits as usize).div_ceil(32) * 4;
                let src_bytes = m.memory.bytes(a[9], stride * buf_h as usize)?.to_vec();
                let mut rgba = vec![0u8; w as usize * buf_h as usize * 4];
                for y in 0..buf_h as usize {
                    let sy = if top_down { y } else { buf_h as usize - 1 - y };
                    let row = &src_bytes[sy * stride..(sy + 1) * stride];
                    for x in 0..w as usize {
                        let idx = match bits {
                            1 => (row[x / 8] >> (7 - (x & 7))) & 1,
                            4 => {
                                if x & 1 == 0 {
                                    row[x / 2] >> 4
                                } else {
                                    row[x / 2] & 0xf
                                }
                            }
                            _ => row[x],
                        } as usize;
                        let px = pal.get(idx).copied().unwrap_or([0, 0, 0, 255]);
                        let dst = (y * w as usize + x) * 4;
                        rgba[dst..dst + 4].copy_from_slice(&px);
                    }
                }
                let layout = Layout::rgba_top_down(w, buf_h)?;
                let mut dest = [a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32];
                let mut src = [a[5] as i32, a[6] as i32, a[7] as i32, a[8] as i32];
                if !stretch {
                    src = [a[5] as i32, a[6] as i32, dest[2], buf_h];
                    dest[3] = buf_h;
                } else if !top_down {
                    src[1] = buf_h.saturating_sub(src[1]).saturating_sub(src[3]);
                }
                g.paint(&mut m.memory, h)?.blit(dest, src, layout, &rgba)?;
                return Ok(src[3] as u32);
            }
            let mut layout = Layout::dib(&m.memory, a[10])?;
            let mut dest = [a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32];
            let mut src = [a[5] as i32, a[6] as i32, a[7] as i32, a[8] as i32];
            if !stretch {
                if a[7] >= layout.height as u32 || a[8] == 0 {
                    return Ok(0);
                }
                let lines = a[8].min(layout.height as u32 - a[7]) as i32;
                let skip = if layout.top_down {
                    a[7] as i32
                } else {
                    layout.height - a[7] as i32 - lines
                };
                layout.height = lines;
                dest[1] = dest[1].saturating_add(skip);
                dest[3] = dest[3].min(lines);
                src[2] = dest[2];
                src[3] = dest[3];
            }
            if !layout.top_down {
                src[1] = layout.height.saturating_sub(src[1]).saturating_sub(src[3]);
            }
            let bytes = m.memory.bytes(a[9], layout.size())?.to_vec();
            g.paint(&mut m.memory, h)?.blit(dest, src, layout, &bytes)?;
            Ok(src[3] as u32)
        }
        _ => Err(format!("unimplemented API gdi32.dll!{name}")),
    }
}
