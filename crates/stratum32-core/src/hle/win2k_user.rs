//! Additional Win2000 user32.dll APIs: PE resources (strings, menus, bitmaps,
//! accelerators, dialog templates), menu operations, rect/point geometry,
//! wsprintfA/W, and common desktop helpers used by winmine/sol/freecell/calc/pinball.
mod display;
use crate::{
    bridge::{Abi, Action},
    classic::{self, Item},
    gdi::{Object, Rect},
    gui::*,
    rsrc::{self, MenuEntry, ResId},
    Machine, Result,
};

// US keyboard, set 1 make codes indexed by scan code.
fn map_key(code: u32, mode: u32) -> u32 {
    const KEYS: &[u8] = &[
        0, 0x1b, 49, 50, 51, 52, 53, 54, 55, 56, 57, 48, 0xbd, 0xbb, 8, 9, b'Q', b'W', b'E', b'R',
        b'T', b'Y', b'U', b'I', b'O', b'P', 0xdb, 0xdd, 13, 0xa2, b'A', b'S', b'D', b'F', b'G',
        b'H', b'J', b'K', b'L', 0xba, 0xde, 0xc0, 0xa0, 0xdc, b'Z', b'X', b'C', b'V', b'B', b'N',
        b'M', 0xbc, 0xbe, 0xbf, 0xa1, 0x6a, 0xa4, 32, 0x14, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75,
        0x76, 0x77, 0x78, 0x79, 0x90, 0x91, 0x24, 0x26, 0x21, 0x6d, 0x25, 0x0c, 0x27, 0x6b, 0x23,
        0x28, 0x22, 0x2d, 0x2e, 0, 0, 0xe2, 0x7a, 0x7b, 0, 0, 0x5b, 0x5c, 0x5d,
    ];
    match mode {
        0 => {
            let key = match code {
                0x10 => 0xa0,
                0x11 | 0xa3 => 0xa2,
                0x12 | 0xa5 => 0xa4,
                0x60..=0x69 => {
                    return [82, 79, 80, 81, 75, 76, 77, 71, 72, 73][(code - 0x60) as usize]
                }
                0x6e => return 0x53,
                0x6f => return 0x35,
                _ => code,
            };
            KEYS.iter().position(|&v| v as u32 == key).unwrap_or(0) as u32
        }
        1 | 3 => {
            let vk = KEYS.get((code & 255) as usize).copied().unwrap_or(0);
            match (mode, vk) {
                (1, 0xa0 | 0xa1) => 0x10,
                (1, 0xa2) => 0x11,
                (1, 0xa4) => 0x12,
                (3, 0xa2 | 0xa4) if code >> 8 == 0xe0 => vk as u32 + 1,
                (_, 0xbf) if code >> 8 == 0xe0 => 0x6f,
                _ => vk as u32,
            }
        }
        2 => match code {
            8 | 9 | 13 | 27 | 32 | 48..=57 | 65..=90 => code,
            0x60..=0x69 => code - 0x60 + 48,
            0xba..=0xc0 => b";=,-./`"[(code - 0xba) as usize] as u32,
            0xdb..=0xde => b"[\\]'"[(code - 0xdb) as usize] as u32,
            _ => 0,
        },
        _ => 0,
    }
}

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "GetMessagePos"
        | "GetMessageTime"
        | "GetCapture"
        | "CloseClipboard"
        | "EmptyClipboard"
        | "CountClipboardFormats"
        | "GetClipboardOwner"
        | "GetClipboardSequenceNumber" => 0,
        "GetKeyboardLayout"
        | "OpenClipboard"
        | "IsClipboardFormatAvailable"
        | "GetClipboardData"
        | "EnumClipboardFormats"
        | "GetWindowContextHelpId"
        | "LockWindowUpdate"
        | "CloseWindow"
        | "FlashWindowEx"
        | "MessageBoxIndirectA" => 1,
        "EnumWindows" | "WaitForInputIdle" | "ValidateRect" | "WindowFromPoint"
        | "MapDialogRect" | "ExitWindowsEx" => 2,
        "EnumDisplaySettingsA"
        | "EnumDisplaySettingsW"
        | "MapVirtualKeyExA"
        | "MapVirtualKeyExW" => 3,
        "EnumDisplaySettingsExA" | "EnumDisplaySettingsExW" => 4,
        "ChangeDisplaySettingsExA" | "ChangeDisplaySettingsExW" => 5,
        "GetUpdateRect" | "CharToOemBuffA" | "GetNextDlgTabItem" => 3,
        "AdjustWindowRectEx" | "ChildWindowFromPointEx" | "RegisterHotKey" => 4,
        "CallWindowProcA" | "ToAscii" => 5,
        "LoadMenuA"
        | "LoadMenuW"
        | "LoadBitmapA"
        | "LoadBitmapW"
        | "LoadAcceleratorsA"
        | "LoadAcceleratorsW"
        | "FindWindowA"
        | "FindWindowW"
        | "GetSystemMenu"
        | "GetWindow"
        | "GetWindowPlacement"
        | "SetWindowPlacement"
        | "UnregisterClassA"
        | "UnregisterClassW"
        | "GetClassLongA"
        | "GetClassLongW"
        | "GetWindowThreadProcessId" => 2,
        "DrawMenuBar"
        | "GetMenu"
        | "MessageBeep"
        | "IsIconic"
        | "GetKeyState"
        | "GetWindowDC"
        | "IsRectEmpty"
        | "SetRectEmpty"
        | "DestroyIcon"
        | "RegisterWindowMessageA"
        | "RegisterWindowMessageW"
        | "RegisterClipboardFormatA"
        | "RegisterClipboardFormatW"
        | "CharNextA"
        | "CharNextW"
        | "CharLowerA"
        | "CharLowerW"
        | "CharUpperA"
        | "CharUpperW"
        | "GetLastActivePopup"
        | "GetWindowTextLengthA"
        | "GetWindowTextLengthW"
        | "GetProcessDefaultLayout"
        | "SetProcessDefaultLayout"
        | "BeginDeferWindowPos"
        | "EndDeferWindowPos"
        | "UnhookWindowsHookEx"
        | "GetTopWindow" => 1,
        "CharPrevExA" | "SetWindowsHookExA" | "SetWindowsHookExW" | "CallNextHookEx"
        | "NotifyWinEvent" => 4,
        "DeferWindowPos" => 8,
        "SetMenu"
        | "GetSubMenu"
        | "SetClipboardData"
        | "GetPriorityClipboardFormat"
        | "EndDialog"
        | "SetCursorPos"
        | "CopyRect"
        | "EqualRect"
        | "InvertRect"
        | "IsChild"
        | "IsDialogMessageA"
        | "IsDialogMessageW"
        | "FlashWindow"
        | "ChangeDisplaySettingsA"
        | "ChangeDisplaySettingsW"
        | "LoadKeyboardLayoutA"
        | "LoadKeyboardLayoutW"
        | "MapVirtualKeyA"
        | "MapVirtualKeyW" => 2,
        "CheckMenuItem"
        | "EnableMenuItem"
        | "FrameRect"
        | "InflateRect"
        | "OffsetRect"
        | "IntersectRect"
        | "UnionRect"
        | "GetDlgItemInt"
        | "TranslateAcceleratorA"
        | "TranslateAcceleratorW"
        | "GetClassNameA"
        | "GetClassNameW"
        | "DeleteMenu"
        | "GetMenuItemID"
        | "GetMenuState"
        | "RemoveMenu"
        | "ChildWindowFromPoint"
        | "EnumChildWindows"
        | "PtInRect"
        | "GetKeyNameTextA"
        | "GetKeyNameTextW" => 3,
        "LoadStringA"
        | "LoadStringW"
        | "SetDlgItemInt"
        | "CheckRadioButton"
        | "GetMenuItemRect"
        | "MapWindowPoints"
        | "WinHelpA"
        | "WinHelpW"
        | "RedrawWindow"
        | "SystemParametersInfoW" => 4,
        "DrawTextA"
        | "DrawTextW"
        | "SendDlgItemMessageA"
        | "SendDlgItemMessageW"
        | "DialogBoxParamA"
        | "DialogBoxParamW"
        | "CreateDialogParamA"
        | "CreateDialogParamW"
        | "CreateDialogIndirectParamA"
        | "CreateDialogIndirectParamW"
        | "DialogBoxIndirectParamA"
        | "DialogBoxIndirectParamW"
        | "CheckMenuRadioItem" => 5,
        "LoadImageA" | "LoadImageW" => 6,
        "ToUnicodeEx" => 7,
        "SetRect" => 5,
        "wsprintfA" | "wsprintfW" => 2, // cdecl; extra args read lazily from guest stack
        _ => return None,
    })
}

pub(super) fn load_menu_res(m: &mut Machine, hinst: u32, id: &ResId) -> Result<u32> {
    let (base, rsrc) = m.module_rsrc(hinst);
    match rsrc::load_menu(&m.memory, base, rsrc, id)? {
        Some(entries) => build_menu(m, &entries),
        None => Ok(0),
    }
}

fn build_menu(m: &mut Machine, entries: &[MenuEntry]) -> Result<u32> {
    let id = (0x30000..0x31000)
        .find(|i| !m.classic.menus.contains_key(i))
        .ok_or("menu limit")?;
    let mut list = Vec::with_capacity(entries.len());
    for e in entries {
        let cmd = if e.flags & 0x10 != 0 {
            build_menu(m, &e.children)?
        } else {
            e.id
        };
        list.push(Item {
            name: e.text.replace('&', ""),
            command: cmd,
            flags: e.flags,
        });
    }
    m.classic.menus.insert(id, list);
    Ok(id)
}

fn format_w(m: &Machine, fmt_ptr: u32, va_base: u32, wide: bool) -> Result<String> {
    let fmt = if wide {
        m.memory.string(fmt_ptr, true)?
    } else {
        crate::win::ansi(m, fmt_ptr)?
    };
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0usize;
    let mut arg_idx = 0u32;
    let mut out = String::new();
    let next_u32 = |idx: &mut u32| -> Result<u32> {
        let v = m.memory.read_u32(va_base + *idx * 4)?;
        *idx += 1;
        Ok(v)
    };
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            break;
        }
        if chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        let mut zero = false;
        let mut left = false;
        while i < chars.len() && matches!(chars[i], '-' | '0' | '+' | ' ') {
            if chars[i] == '0' {
                zero = true;
            } else if chars[i] == '-' {
                left = true;
            }
            i += 1;
        }
        let mut width = 0usize;
        while i < chars.len() && chars[i].is_ascii_digit() {
            width = width * 10 + (chars[i] as u8 - b'0') as usize;
            i += 1;
        }
        let mut long_mod = false;
        if i < chars.len() && matches!(chars[i], 'l' | 'h') {
            long_mod = chars[i] == 'l';
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let spec = chars[i];
        i += 1;
        let piece = match spec {
            'd' | 'i' => format!("{}", next_u32(&mut arg_idx)? as i32),
            'u' => format!("{}", next_u32(&mut arg_idx)?),
            'x' => format!("{:x}", next_u32(&mut arg_idx)?),
            'X' => format!("{:X}", next_u32(&mut arg_idx)?),
            'c' => char::from_u32(next_u32(&mut arg_idx)?)
                .unwrap_or(' ')
                .to_string(),
            's' | 'S' => {
                let p = next_u32(&mut arg_idx)?;
                if p == 0 {
                    String::new()
                } else {
                    let is_w = if spec == 'S' { !wide } else { wide || long_mod };
                    if is_w {
                        m.memory.string(p, true)?
                    } else {
                        crate::win::ansi(m, p)?
                    }
                }
            }
            other => format!("%{other}"),
        };
        let pad = width.saturating_sub(piece.chars().count());
        if left {
            out.push_str(&piece);
            out.extend(std::iter::repeat_n(' ', pad));
        } else {
            let ch = if zero && matches!(spec, 'd' | 'i' | 'u' | 'x' | 'X') {
                '0'
            } else {
                ' '
            };
            out.extend(std::iter::repeat_n(ch, pad));
            out.push_str(&piece);
        }
    }
    Ok(out)
}

pub(super) fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<Action> {
    let wide = name.ends_with('W');
    let val = match name {
        "GetMessagePos" => {
            (m.gui.message_point[0] & 0xffff) | ((m.gui.message_point[1] & 0xffff) << 16)
        }
        "SetCursorPos" => {
            let (w, h) = m.desktop_size();
            let point = [
                (a[0] as i32).clamp(0, w - 1) as u32,
                (a[1] as i32).clamp(0, h - 1) as u32,
            ];
            m.gui.point = point;
            m.gui.cursor_warp = Some(point);
            1
        }
        "GetMessageTime" => (m.clock_us / 1000) as u32,
        "GetCapture" => m.gui.capture,
        "GetKeyboardLayout" => 0x0409_0409,
        "LoadKeyboardLayoutA" | "LoadKeyboardLayoutW" => {
            let layout = m.memory.string(a[0], wide)?;
            if layout != "00000409" {
                return crate::win::fail(m, 87, 0).map(Action::Return);
            }
            0x0409_0409
        }
        "GetProcessDefaultLayout" => {
            if a[0] != 0 {
                m.memory.write_u32(a[0], 0)?;
            }
            1
        }
        "SetProcessDefaultLayout" => 1,
        "MapVirtualKeyA" | "MapVirtualKeyW" | "MapVirtualKeyExA" | "MapVirtualKeyExW" => {
            map_key(a[0], a[1])
        }
        "GetKeyNameTextA" | "GetKeyNameTextW" => {
            let vk = map_key((a[0] >> 16) & 0xff, 1) as u8;
            let name = match vk {
                0x20 => "Space".to_string(),
                0x1b => "Esc".to_string(),
                0x0d => "Enter".to_string(),
                0x41..=0x5a | 0x30..=0x39 => (vk as char).to_string(),
                _ => format!("Key{vk}"),
            };
            super::controls::write_text(m, &name, a[1], a[2], wide)?
        }
        "FindWindowA" | "FindWindowW" => {
            let want_title = if a[1] == 0 {
                None
            } else {
                Some(if wide {
                    m.memory.string(a[1], true)?
                } else {
                    crate::win::ansi(m, a[1])?
                })
            };
            let hit = m
                .gui
                .window
                .iter()
                .chain(m.gui.secondary.values())
                .find(|w| want_title.as_deref().is_none_or(|t| w.title == t))
                .map_or(0, |w| w.hwnd);
            hit
        }
        "GetSystemMenu" => 0,
        "GetWindow" => 0,
        "GetLastActivePopup" => m.gui.top_visible().map_or(a[0], |w| w.hwnd),
        "GetWindowPlacement" => {
            let w = m.gui.window(a[0])?;
            m.memory.bytes_mut(a[1], 44)?.fill(0);
            m.memory.write_u32(a[1], 44)?;
            m.memory
                .write_u32(a[1] + 8, if w.visible { 1 } else { 0 })?;
            w.outer.write(&mut m.memory, a[1] + 28)?;
            1
        }
        "SetWindowPlacement" => 1,
        "GetMenuState" => 0,
        "RemoveMenu" => 1,
        "ChildWindowFromPoint" => a[0],
        "CharNextA" => {
            if a[0] != 0 && m.memory.read_u8(a[0])? != 0 {
                a[0] + 1
            } else {
                a[0]
            }
        }
        "CharPrevExA" => {
            let (start, cur) = (a[1], a[2]);
            if cur > start {
                cur - 1
            } else {
                start
            }
        }
        "CharNextW" => {
            if a[0] != 0 && m.memory.read_u16(a[0])? != 0 {
                a[0] + 2
            } else {
                a[0]
            }
        }
        "CharLowerA" => {
            if a[0] <= 0xffff {
                (a[0] as u8).to_ascii_lowercase() as u32
            } else {
                let mut cur = a[0];
                for _ in 0..(1 << 20) {
                    let b = m.memory.read_u8(cur)?;
                    if b == 0 {
                        break;
                    }
                    let lo = b.to_ascii_lowercase();
                    if lo != b {
                        m.memory.write_u8(cur, lo)?;
                    }
                    cur = cur.wrapping_add(1);
                }
                a[0]
            }
        }
        "CharLowerW" => {
            if a[0] <= 0xffff {
                char::from_u32(a[0])
                    .and_then(|c| c.to_lowercase().next())
                    .map_or(a[0], |c| c as u32)
            } else {
                let mut cur = a[0];
                for _ in 0..(1 << 20) {
                    let u = m.memory.read_u16(cur)?;
                    if u == 0 {
                        break;
                    }
                    if let Some(ch) = char::from_u32(u as u32) {
                        if let Some(lo) = ch.to_lowercase().next() {
                            let lo_u = lo as u32;
                            if lo_u <= 0xffff && lo_u as u16 != u {
                                m.memory.write_u16(cur, lo_u as u16)?;
                            }
                        }
                    }
                    cur = cur.wrapping_add(2);
                }
                a[0]
            }
        }
        "CharUpperA" => {
            if a[0] <= 0xffff {
                (a[0] as u8).to_ascii_uppercase() as u32
            } else {
                let mut cur = a[0];
                for _ in 0..(1 << 20) {
                    let b = m.memory.read_u8(cur)?;
                    if b == 0 {
                        break;
                    }
                    let up = b.to_ascii_uppercase();
                    if up != b {
                        m.memory.write_u8(cur, up)?;
                    }
                    cur = cur.wrapping_add(1);
                }
                a[0]
            }
        }
        "CharUpperW" => {
            if a[0] <= 0xffff {
                char::from_u32(a[0])
                    .and_then(|c| c.to_uppercase().next())
                    .map_or(a[0], |c| c as u32)
            } else {
                let mut cur = a[0];
                for _ in 0..(1 << 20) {
                    let u = m.memory.read_u16(cur)?;
                    if u == 0 {
                        break;
                    }
                    if let Some(ch) = char::from_u32(u as u32) {
                        if let Some(up) = ch.to_uppercase().next() {
                            let up_u = up as u32;
                            if up_u <= 0xffff && up_u as u16 != u {
                                m.memory.write_u16(cur, up_u as u16)?;
                            }
                        }
                    }
                    cur = cur.wrapping_add(2);
                }
                a[0]
            }
        }
        "GetWindowTextLengthA" | "GetWindowTextLengthW" => {
            if let Some(i) = m.classic.child(a[0]) {
                let s = &m.classic.controls[i].text;
                if wide {
                    s.encode_utf16().count() as u32
                } else {
                    s.len() as u32
                }
            } else if let Ok(w) = m.gui.window(a[0]) {
                if wide {
                    w.title.encode_utf16().count() as u32
                } else {
                    w.title.len() as u32
                }
            } else {
                0
            }
        }
        "IsIconic" => 0,
        "IsChild" => m
            .classic
            .child(a[1])
            .is_some_and(|i| m.classic.controls[i].parent == a[0]) as u32,
        "GetKeyState" => {
            if a[0] < 256 && m.win.keys[(a[0] / 8) as usize] & (1 << (a[0] % 8)) != 0 {
                0xffff_8000
            } else {
                0
            }
        }
        "GetWindowDC" => {
            if (a[0] == 0 || a[0] == 0x10000) && m.graphics.front.is_none() {
                m.graphics.create_dc(true, None)?
            } else {
                m.graphics.create_dc_for(
                    false,
                    if a[0] == 0 || a[0] == 0x10000 || m.gui.is_primary(a[0]) {
                        0
                    } else {
                        a[0]
                    },
                    None,
                )?
            }
        }
        "MessageBeep" | "FlashWindow" | "WinHelpA" | "WinHelpW" | "DestroyIcon"
        | "UnregisterClassA" | "UnregisterClassW" | "DrawMenuBar" | "RedrawWindow" => 1,
        "EnumDisplaySettingsA"
        | "EnumDisplaySettingsW"
        | "EnumDisplaySettingsExA"
        | "EnumDisplaySettingsExW" => display::enumerate(m, wide, a),
        "ChangeDisplaySettingsA"
        | "ChangeDisplaySettingsW"
        | "ChangeDisplaySettingsExA"
        | "ChangeDisplaySettingsExW" => display::change(m, wide, a)?,
        "RegisterWindowMessageA"
        | "RegisterWindowMessageW"
        | "RegisterClipboardFormatA"
        | "RegisterClipboardFormatW" => {
            let s = if wide {
                m.memory.string(a[0], true)?
            } else {
                crate::win::ansi(m, a[0])?
            };
            0xc000
                + (s.bytes()
                    .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32))
                    & 0x3fff)
        }
        "SystemParametersInfoW" => {
            if a[0] == 48 && a[2] != 0 {
                let (w, hgt) = m.desktop_size();
                Rect::new(0, 0, w, hgt).write(&mut m.memory, a[2])?;
                1
            } else {
                0
            }
        }
        "LoadMenuA" | "LoadMenuW" => {
            let (base, rsrc) = m.module_rsrc(a[0]);
            let id = ResId::from_param(&m.memory, a[1], wide)?;
            match rsrc::load_menu(&m.memory, base, rsrc, &id)? {
                Some(entries) => build_menu(m, &entries)?,
                None => 0,
            }
        }
        "LoadBitmapA" | "LoadBitmapW" => {
            let (base, rsrc) = m.module_rsrc(a[0]);
            let id = ResId::from_param(&m.memory, a[1], wide)?;
            let Some((va, sz)) =
                rsrc::find_resource(&m.memory, base, rsrc, &ResId::Id(rsrc::RT_BITMAP), &id, 0)
            else {
                return Ok(Action::Return(0));
            };
            let bmp = rsrc::decode_bitmap(&m.memory, va, sz)?;
            m.graphics.create(Object::Bitmap(bmp))?
        }
        "LoadImageA" | "LoadImageW" => {
            if a[2] == 0 {
                // IMAGE_BITMAP
                let (base, rsrc) = m.module_rsrc(a[0]);
                let id = ResId::from_param(&m.memory, a[1], wide)?;
                if let Some((va, sz)) =
                    rsrc::find_resource(&m.memory, base, rsrc, &ResId::Id(rsrc::RT_BITMAP), &id, 0)
                {
                    let bmp = rsrc::decode_bitmap(&m.memory, va, sz)?;
                    m.graphics.create(Object::Bitmap(bmp))?
                } else {
                    0
                }
            } else if a[2] == 1 {
                0x5200_0000 | (a[1] & 0xffff)
            } else {
                0x5100_0000 | (a[1] & 0xffff)
            }
        }
        "LoadStringA" | "LoadStringW" => {
            let (base, rsrc) = m.module_rsrc(a[0]);
            let Some(s) = rsrc::load_string(&m.memory, base, rsrc, a[1]) else {
                return Ok(Action::Return(0));
            };
            if a[3] == 0 {
                return Ok(Action::Return(0));
            }
            super::controls::write_text(m, &s, a[2], a[3], wide)?
        }
        "LoadAcceleratorsA" | "LoadAcceleratorsW" => {
            let (base, rsrc) = m.module_rsrc(a[0]);
            let id = ResId::from_param(&m.memory, a[1], wide)?;
            let table = rsrc::load_accelerators(&m.memory, base, rsrc, &id);
            if table.is_empty() {
                0
            } else {
                let h = 0x5500_0000 | (a[1] & 0xffff);
                let _ = table;
                h
            }
        }
        "TranslateAcceleratorA"
        | "TranslateAcceleratorW"
        | "IsDialogMessageA"
        | "IsDialogMessageW" => 0,
        "GetMenu" => m.gui.window(a[0]).map_or(0, |w| w.menu),
        "SetMenu" => {
            if let Ok(w) = m.gui.window_mut(a[0]) {
                w.menu = a[1];
            }
            if m.gui.is_primary(a[0]) {
                m.classic.menu = a[1];
            }
            m.classic.dirty = true;
            1
        }
        "GetSubMenu" => m
            .classic
            .menus
            .get(&a[0])
            .and_then(|v| v.get(a[1] as usize))
            .filter(|i| i.flags & 0x10 != 0)
            .map_or(0, |i| i.command),
        "GetMenuItemID" => m
            .classic
            .menus
            .get(&a[0])
            .and_then(|v| v.get(a[1] as usize))
            .map_or(u32::MAX, |i| i.command),
        "CheckMenuItem" => {
            let by_pos = a[2] & 0x400 != 0;
            let checked = a[2] & 8 != 0;
            let mut prev = 0u32;
            for items in m.classic.menus.values_mut() {
                if let Some(item) = if by_pos {
                    items.get_mut(a[1] as usize)
                } else {
                    items.iter_mut().find(|i| i.command == a[1])
                } {
                    prev = item.flags & 8;
                    if checked {
                        item.flags |= 8;
                    } else {
                        item.flags &= !8;
                    }
                    m.classic.dirty = true;
                    break;
                }
            }
            prev
        }
        "EnableMenuItem" => {
            let by_pos = a[2] & 0x400 != 0;
            let disabled = a[2] & 3 != 0;
            for items in m.classic.menus.values_mut() {
                if let Some(item) = if by_pos {
                    items.get_mut(a[1] as usize)
                } else {
                    items.iter_mut().find(|i| i.command == a[1])
                } {
                    if disabled {
                        item.flags |= 3;
                    } else {
                        item.flags &= !3;
                    }
                    m.classic.dirty = true;
                    break;
                }
            }
            0
        }
        "DeleteMenu" | "CheckMenuRadioItem" => 1,
        "GetMenuItemRect" => {
            Rect::xywh(0, 0, 40, classic::theme::MENU_HEIGHT).write(&mut m.memory, a[3])?;
            1
        }
        "SetRect" => {
            Rect::new(a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32)
                .write(&mut m.memory, a[0])?;
            1
        }
        "SetRectEmpty" => {
            Rect::default().write(&mut m.memory, a[0])?;
            1
        }
        "IsRectEmpty" => Rect::read(&m.memory, a[0])?.empty() as u32,
        "CopyRect" => {
            let r = Rect::read(&m.memory, a[1])?;
            r.write(&mut m.memory, a[0])?;
            1
        }
        "EqualRect" => (Rect::read(&m.memory, a[0])? == Rect::read(&m.memory, a[1])?) as u32,
        "OffsetRect" => {
            let r = Rect::read(&m.memory, a[0])?.offset(a[1] as i32, a[2] as i32);
            r.write(&mut m.memory, a[0])?;
            1
        }
        "InflateRect" => {
            let r = Rect::read(&m.memory, a[0])?;
            let (dx, dy) = (a[1] as i32, a[2] as i32);
            Rect::new(r.left - dx, r.top - dy, r.right + dx, r.bottom + dy)
                .write(&mut m.memory, a[0])?;
            1
        }
        "IntersectRect" => {
            let r = Rect::read(&m.memory, a[1])?.intersection(Rect::read(&m.memory, a[2])?);
            let ok = !r.empty();
            (if ok { r } else { Rect::default() }).write(&mut m.memory, a[0])?;
            ok as u32
        }
        "UnionRect" => {
            let r = Rect::read(&m.memory, a[1])?.union(Rect::read(&m.memory, a[2])?);
            r.write(&mut m.memory, a[0])?;
            (!r.empty()) as u32
        }
        "PtInRect" => {
            let r = Rect::read(&m.memory, a[0])?;
            // In Win32 stdcall, PtInRect(const RECT*, POINT) passes POINT {x, y} in stack slots a[1], a[2].
            r.contains(a[1] as i32, a[2] as i32) as u32
        }
        "MapWindowPoints" => {
            let (fx, fy) = if a[0] == 0 {
                (0, 0)
            } else if m.gui.is_primary(a[0]) {
                let c = m.classic.client();
                (c.left, c.top)
            } else {
                let (_, _, c) = classic::secondary_rects(m.gui.window(a[0])?);
                (c.left, c.top)
            };
            let (tx, ty) = if a[1] == 0 {
                (0, 0)
            } else if m.gui.is_primary(a[1]) {
                let c = m.classic.client();
                (c.left, c.top)
            } else {
                let (_, _, c) = classic::secondary_rects(m.gui.window(a[1])?);
                (c.left, c.top)
            };
            let (dx, dy) = (fx - tx, fy - ty);
            for i in 0..a[3] {
                let p = a[2] + i * 8;
                let x = m.memory.read_u32(p)? as i32 + dx;
                let y = m.memory.read_u32(p + 4)? as i32 + dy;
                m.memory.write_u32(p, x as u32)?;
                m.memory.write_u32(p + 4, y as u32)?;
            }
            (dx as u16 as u32) | ((dy as u16 as u32) << 16)
        }
        "InvertRect" => {
            let r = Rect::read(&m.memory, a[1])?;
            m.graphics
                .paint(&mut m.memory, a[0])?
                .fill(r, classic::theme::SHADOW);
            1
        }
        "FrameRect" => {
            let r = Rect::read(&m.memory, a[1])?;
            if let Some(c) = m.graphics.brush(a[2])? {
                m.graphics
                    .paint(&mut m.memory, a[0])?
                    .rectangle(r, None, Some(c), 1);
            }
            1
        }
        "DrawTextA" | "DrawTextW" => {
            let dc = m.graphics.dc(a[0])?;
            let len = a[2] as i32;
            let text = if len < 0 {
                if wide {
                    m.memory.string(a[1], true)?
                } else {
                    crate::win::ansi(m, a[1])?
                }
            } else if wide {
                let units = m
                    .memory
                    .bytes(a[1], len as usize * 2)?
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|s| u16::from_le_bytes([s[0], s[1]]))
                    .collect::<Vec<_>>();
                String::from_utf16_lossy(&units)
            } else {
                encoding_rs::SHIFT_JIS
                    .decode(m.memory.bytes(a[1], len as usize)?)
                    .0
                    .into_owned()
            };
            let r = Rect::read(&m.memory, a[3])?;
            let flags = a[4];
            let tw = crate::classic::font::measure(&text);
            if flags & 0x400 != 0 {
                // DT_CALCRECT
                let out = Rect::new(r.left, r.top, r.left + tw, r.top + 13);
                out.write(&mut m.memory, a[3])?;
            } else {
                let x = if flags & 0x01 != 0 {
                    r.left + (r.w() - tw) / 2
                } else if flags & 0x02 != 0 {
                    r.right - tw
                } else {
                    r.left
                };
                let y = if flags & 0x20 != 0 && flags & 0x04 != 0 {
                    r.top + (r.h() - 11) / 2
                } else if flags & 0x20 != 0 && flags & 0x08 != 0 {
                    r.bottom - 13
                } else {
                    r.top + 1
                };
                m.graphics
                    .paint(&mut m.memory, a[0])?
                    .label(x, y, &text, dc.text, false);
            }
            13
        }
        "wsprintfA" | "wsprintfW" => {
            let sp = m.cpu.regs[crate::cpu::ESP];
            let s = format_w(m, a[1], sp + 12, wide)?;
            super::controls::write_text(m, &s, a[0], 1024, wide)?
        }
        "SetDlgItemInt" => {
            let s = if a[3] != 0 {
                (a[2] as i32).to_string()
            } else {
                a[2].to_string()
            };
            if let Some(c) = m
                .classic
                .controls
                .iter_mut()
                .find(|c| c.handle != 0 && c.id == a[1] && (a[0] == 0 || c.parent == a[0]))
            {
                c.text = s;
                m.classic.dirty = true;
                1
            } else {
                0
            }
        }
        "GetDlgItemInt" => {
            let found = m
                .classic
                .controls
                .iter()
                .find(|c| c.handle != 0 && c.id == a[1] && (a[0] == 0 || c.parent == a[0]))
                .map(|c| c.text.trim().to_string());
            let parsed = found.and_then(|s| {
                if a[3] != 0 {
                    s.parse::<i32>().ok().map(|v| v as u32)
                } else {
                    s.parse::<u32>().ok()
                }
            });
            if a[2] != 0 {
                m.memory.write_u32(a[2], parsed.is_some() as u32)?;
            }
            parsed.unwrap_or(0)
        }
        "CheckRadioButton" => {
            for c in &mut m.classic.controls {
                if c.parent == a[0] && c.id >= a[1] && c.id <= a[2] {
                    c.checked = c.id == a[3];
                }
            }
            m.classic.dirty = true;
            1
        }
        "SendDlgItemMessageA" | "SendDlgItemMessageW" => {
            let Some(hwnd) = m
                .classic
                .controls
                .iter()
                .find(|c| c.handle != 0 && c.id == a[1] && (a[0] == 0 || c.parent == a[0]))
                .map(|c| c.handle)
            else {
                return Ok(Action::Return(0));
            };
            let msg_name = if wide { "SendMessageW" } else { "SendMessageA" };
            // Dialog item messages must run a guest subclass before reaching
            // the system control. The subclass may translate item data.
            return super::user32::invoke(m, msg_name, &[hwnd, a[2], a[3], a[4]]);
        }
        "GetClassNameA" | "GetClassNameW" => {
            let cname = if let Some(i) = m.classic.child(a[0]) {
                let c = &m.classic.controls[i];
                if let Some(class) = c.class_atom.and_then(|atom| m.gui.classes.get(&atom)) {
                    let name = class.name.clone();
                    return super::controls::write_text(m, &name, a[1], a[2], wide)
                        .map(Action::Return);
                }
                match c.kind {
                    classic::Kind::Button => "Button",
                    classic::Kind::Edit => "Edit",
                    classic::Kind::Static => "Static",
                    classic::Kind::Scroll => "ScrollBar",
                    classic::Kind::ListBox => "ListBox",
                    classic::Kind::ComboBox => "ComboBox",
                    classic::Kind::Progress => "msctls_progress32",
                    classic::Kind::TrackBar => "msctls_trackbar32",
                    classic::Kind::TreeView => "SysTreeView32",
                    classic::Kind::ListView => "SysListView32",
                    classic::Kind::StatusBar => "msctls_statusbar32",
                    classic::Kind::ToolBar => "ToolbarWindow32",
                }
            } else {
                "Window"
            };
            super::controls::write_text(m, cname, a[1], a[2], wide)?
        }
        "DialogBoxParamA"
        | "DialogBoxParamW"
        | "CreateDialogParamA"
        | "CreateDialogParamW"
        | "DialogBoxIndirectParamA"
        | "DialogBoxIndirectParamW"
        | "CreateDialogIndirectParamA"
        | "CreateDialogIndirectParamW" => {
            let tpl = if name.contains("Indirect") {
                if a[1] == 0 {
                    return Ok(Action::Return(0));
                }
                let avail = m.memory.size().saturating_sub(a[1]).min(65536);
                rsrc::parse_dialog(&m.memory, a[1], avail)?
            } else {
                let (base, rsrc) = m.module_rsrc(a[0]);
                let id = ResId::from_param(&m.memory, a[1], wide)?;
                let Some((va, sz)) =
                    rsrc::find_resource(&m.memory, base, rsrc, &ResId::Id(rsrc::RT_DIALOG), &id, 0)
                else {
                    return Ok(Action::Return(u32::MAX));
                };
                rsrc::parse_dialog(&m.memory, va, sz)?
            };
            let is_modal = name.starts_with("DialogBox");
            let init_visible = is_modal || (tpl.style & 0x1000_0000 != 0);
            let dlg_style = if init_visible {
                tpl.style | 0x1000_0000
            } else {
                tpl.style
            };
            let has_cap = dlg_style & 0xc00000 == 0xc00000;
            let border_style = if tpl.style & 0x80 != 0 {
                dlg_style | 0x400000
            } else {
                dlg_style
            };
            let b = classic::secondary_border(border_style);
            let cap_h = if has_cap {
                classic::theme::CAPTION_HEIGHT
            } else {
                0
            };
            let cw = tpl.rect.w().max(120);
            let ch = tpl.rect.h().max(80);
            let w = cw + b * 2;
            let h = ch + b * 2 + cap_h;
            let proc = if a[3] != 0 {
                a[3]
            } else if !tpl.class.is_empty() {
                m.gui
                    .classes
                    .values()
                    .find(|c| c.name.eq_ignore_ascii_case(&tpl.class))
                    .map_or(0, |c| c.proc)
            } else {
                0
            };
            let init_param = a[4];
            let owner = a[2];
            m.gui.sequence += 1;
            let hdlg = 0x10000 + m.gui.sequence;
            m.classic.ensure_screen()?;
            let outer = Rect::xywh(60, 60, w, h);
            let cur = m.classic.screen.as_ref().unwrap().layout;
            let need_w = cur.width.max((outer.right + 40).min(4096));
            let need_h = cur.height.max((outer.bottom + 40).min(4096));
            if need_w > cur.width || need_h > cur.height {
                m.classic.screen = Some(crate::gdi::Bitmap::host(need_w, need_h)?);
            }
            let is_child_dlg = tpl.style & 0x4000_0000 != 0 && !is_modal;
            let bmp = if is_child_dlg {
                crate::gdi::Bitmap::host_transparent(cw, ch)?
            } else {
                let mut b = crate::gdi::Bitmap::host(cw, ch)?;
                if let Ok(Some(bg)) = m.graphics.brush(16) {
                    b.painter(&mut m.memory, None)?
                        .fill(Rect::xywh(0, 0, cw, ch), bg);
                }
                b
            };
            m.graphics.surfaces.insert(hdlg, bmp);
            let mut longs = std::collections::BTreeMap::new();
            if proc != 0 {
                longs.insert(4, proc); // DWL_DLGPROC
            }
            m.gui.secondary.insert(
                hdlg,
                Window {
                    class_style: 0x0008, // CS_DBLCLKS
                    hwnd: hdlg,
                    owner,
                    title: tpl.title,
                    proc,
                    background: 16, // COLOR_BTNFACE + 1
                    style: border_style,
                    ex_style: tpl.ex_style,
                    menu: 0,
                    outer,
                    bounds: Rect::new(0, 0, cw, ch),
                    visible: init_visible,
                    enabled: true,
                    destroying: false,
                    invalid: Some(Rect::new(0, 0, cw, ch)),
                    erase: true,
                    longs,
                },
            );
            m.gui.z_order.push(hdlg);
            for c in tpl.controls {
                let kind = super::controls::control_kind(&c.class.to_ascii_uppercase(), 0)
                    .unwrap_or(classic::Kind::Static);
                let handle = 0x20000 + m.classic.controls.len() as u32;
                let owner_draw = kind == classic::Kind::Button && c.style & 15 == 0x0b;
                let (cid, rect) = (c.id, c.rect);
                m.classic.push_child(classic::Control {
                    kind,
                    rect: c.rect,
                    handle,
                    parent: hdlg,
                    id: c.id,
                    style: c.style,
                    text: c.text,
                    checked: false,
                    caret: 0,
                    anchor: 0,
                    pos: 0,
                    min: 0,
                    max: 100,
                    step: 10,
                    items: Vec::new(),
                    selected: -1,
                    dropped: false,
                    selection_height: 15,
                    item_height: 14,
                    top_index: 0,
                    row_heights: Vec::new(),
                    proc: 0,
                    class_atom: None,
                    destroying: false,
                    longs: Default::default(),
                    invalid: (c.style & 0x1000_0000 != 0 && c.rect.w() > 0 && c.rect.h() > 0)
                        .then(|| Rect::xywh(0, 0, c.rect.w(), c.rect.h())),
                });
                let draw_target = if proc != 0 {
                    hdlg
                } else if owner != 0 {
                    owner
                } else {
                    m.gui.window.as_ref().map_or(0, |w| w.hwnd)
                };
                if owner_draw && draw_target != 0 {
                    let dc = m.graphics.create_dc_for(false, hdlg, Some(rect))?;
                    let dis = m.heap.alloc(&mut m.memory, 48, true)?;
                    if dis != 0 {
                        m.memory.write_u32(dis, 4)?; // ODT_BUTTON
                        m.memory.write_u32(dis + 4, cid)?;
                        m.memory.write_u32(dis + 12, 1)?; // ODA_DRAWENTIRE
                        m.memory.write_u32(dis + 20, handle)?;
                        m.memory.write_u32(dis + 24, dc)?;
                        Rect::xywh(0, 0, rect.w(), rect.h()).write(&mut m.memory, dis + 28)?;
                        m.gui
                            .post([draw_target, 0x002b, cid, dis], (m.clock_us / 1000) as u32);
                    }
                }
            }
            m.classic.dirty = true;
            if proc == 0 {
                return Ok(Action::Return(if is_modal { 0 } else { hdlg }));
            }
            return Ok(Action::Callback {
                addr: proc,
                args: [hdlg, 0x110, 0, init_param], // WM_INITDIALOG
                finish: if is_modal {
                    |_, _, _| Ok(0)
                } else {
                    |_, args, _| Ok(args[0])
                },
            });
        }
        "EndDialog" => {
            if !m.gui.secondary.contains_key(&a[0]) {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            }
            super::user32::discard(m, a[0]);
            1
        }
        "OpenClipboard" => {
            if let Some(cur) = m.win.clipboard.open_hwnd {
                if cur != a[0] {
                    return crate::win::fail(m, 5, 0).map(Action::Return);
                }
            }
            m.win.clipboard.open_hwnd = Some(a[0]);
            1
        }
        "CloseClipboard" => {
            if m.win.clipboard.open_hwnd.is_none() {
                return crate::win::fail(m, 1418, 0).map(Action::Return);
            }
            m.win.clipboard.open_hwnd = None;
            1
        }
        "EmptyClipboard" => {
            let Some(hwnd) = m.win.clipboard.open_hwnd else {
                return crate::win::fail(m, 1418, 0).map(Action::Return);
            };
            m.win.clipboard.formats.clear();
            m.win.clipboard.owner = hwnd;
            m.win.clipboard.seq = m.win.clipboard.seq.wrapping_add(1);
            1
        }
        "GetClipboardOwner" => m.win.clipboard.owner,
        "GetClipboardSequenceNumber" => m.win.clipboard.seq,
        "CountClipboardFormats" => m.win.clipboard.formats.len() as u32,
        "IsClipboardFormatAvailable" => {
            let f = a[0];
            let has = m.win.clipboard.formats.contains_key(&f)
                || (f == 1 && m.win.clipboard.formats.contains_key(&13))
                || (f == 13 && m.win.clipboard.formats.contains_key(&1));
            u32::from(has)
        }
        "EnumClipboardFormats" => {
            let cur = a[0];
            let next = if cur == 0 {
                m.win.clipboard.formats.keys().next().copied()
            } else {
                m.win
                    .clipboard
                    .formats
                    .range((cur + 1)..)
                    .next()
                    .map(|(&k, _)| k)
            };
            next.unwrap_or(0)
        }
        "GetPriorityClipboardFormat" => {
            let mut found = u32::MAX; // -1 if formats exist but none match
            if m.win.clipboard.formats.is_empty() {
                found = 0;
            } else {
                for i in 0..a[1] {
                    let f = m.memory.read_u32(a[0] + i * 4)?;
                    let has = m.win.clipboard.formats.contains_key(&f)
                        || (f == 1 && m.win.clipboard.formats.contains_key(&13))
                        || (f == 13 && m.win.clipboard.formats.contains_key(&1));
                    if has {
                        found = f;
                        break;
                    }
                }
            }
            found
        }
        "SetClipboardData" => {
            if m.win.clipboard.open_hwnd.is_none() {
                return crate::win::fail(m, 1418, 0).map(Action::Return);
            }
            let fmt = a[0];
            let hmem = a[1];
            let data = if hmem == 0 {
                Vec::new()
            } else if let Some(sz) = m.heap.size(hmem) {
                m.memory.bytes(hmem, sz as usize)?.to_vec()
            } else if fmt == 1 {
                let mut s = crate::win::ansi(m, hmem)?.into_bytes();
                s.push(0);
                s
            } else if fmt == 13 {
                m.memory
                    .string(hmem, true)?
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .flat_map(u16::to_le_bytes)
                    .collect()
            } else {
                return crate::win::fail(m, 6, 0).map(Action::Return);
            };
            m.win.clipboard.formats.insert(fmt, data);
            m.win.clipboard.seq = m.win.clipboard.seq.wrapping_add(1);
            hmem
        }
        "SetWindowsHookExA" | "SetWindowsHookExW" => {
            let (id_hook, lpfn, _hmod, tid) = (a[0] as i32, a[1], a[2], a[3]);
            if lpfn == 0 {
                return crate::win::fail(m, 87, 0).map(Action::Return);
            }
            m.win.sync_seq = m.win.sync_seq.wrapping_add(1);
            let hhk = 0x5700_0000 | (m.win.sync_seq & 0x00ff_ffff);
            m.win.hooks.insert(hhk, (id_hook, lpfn, tid));
            hhk
        }
        "UnhookWindowsHookEx" => {
            if m.win.hooks.remove(&a[0]).is_some() {
                1
            } else {
                return crate::win::fail(m, 1404, 0).map(Action::Return);
            }
        }
        "CallNextHookEx" => 0,
        "NotifyWinEvent" => 0,
        "GetWindowThreadProcessId" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 1)?;
            }
            m.sched.active_tid
        }
        "GetClassLongA" | "GetClassLongW" => 0,
        "GetTopWindow" => {
            if a[0] == 0 {
                m.gui.top_visible().map_or(0, |w| w.hwnd)
            } else {
                m.classic
                    .controls
                    .iter()
                    .find(|c| c.parent == a[0] && c.handle != 0)
                    .map_or(0, |c| c.handle)
            }
        }
        "EnumWindows" | "EnumChildWindows" => {
            let lpfn = a[a.len() - 2];
            let lparam = a[a.len() - 1];
            if lpfn == 0 {
                return Ok(Action::Return(0));
            }
            let handles: Vec<u32> = if name == "EnumWindows" || a[0] == 0 {
                m.gui
                    .window
                    .iter()
                    .chain(m.gui.secondary.values())
                    .filter(|w| !w.destroying && w.style & 0x4000_0000 == 0)
                    .map(|w| w.hwnd)
                    .collect()
            } else {
                m.classic
                    .controls
                    .iter()
                    .filter(|c| c.handle != 0 && c.parent == a[0])
                    .map(|c| c.handle)
                    .collect()
            };
            let mut windows = handles.into_iter();
            let Some(first) = windows.next() else {
                return Ok(Action::Return(1));
            };
            fn next_window(
                m: &mut Machine,
                call: &crate::bridge::Call,
                result: u32,
            ) -> Result<crate::bridge::InvokeOutcome> {
                let key = (m.sched.active_tid, m.frames.len());
                if result != 0 {
                    if let Some(hwnd) = m.win.window_enums.get_mut(&key).and_then(Iterator::next) {
                        let args = &call.args;
                        return Ok(crate::bridge::InvokeOutcome::Next {
                            addr: args[args.len() - 2],
                            args: vec![hwnd, args[args.len() - 1]],
                            abi: Abi::Stdcall,
                        });
                    }
                }
                m.win.window_enums.remove(&key);
                Ok(crate::bridge::InvokeOutcome::Done(u32::from(result != 0)))
            }
            // Callbacks can yield or enumerate more windows on the same thread.
            m.win
                .window_enums
                .insert((m.sched.active_tid, m.frames.len()), windows);
            return Ok(Action::Invoke {
                addr: lpfn,
                args: vec![first, lparam],
                abi: Abi::Stdcall,
                finish: next_window,
            });
        }
        "BeginDeferWindowPos" => {
            m.win.sync_seq = m.win.sync_seq.wrapping_add(1);
            let hdwp = 0x5600_0000 | (m.win.sync_seq & 0x00ff_ffff);
            let cap = (a[0] as usize).min(256);
            m.win.defer_pos.insert(hdwp, Vec::with_capacity(cap));
            hdwp
        }
        "DeferWindowPos" => {
            let hdwp = a[0];
            let Some(list) = m.win.defer_pos.get_mut(&hdwp) else {
                return Ok(Action::Return(0));
            };
            list.push((
                a[1],
                a[3] as i32,
                a[4] as i32,
                a[5] as i32,
                a[6] as i32,
                a[7],
            ));
            hdwp
        }
        "EndDeferWindowPos" => {
            let Some(list) = m.win.defer_pos.remove(&a[0]) else {
                return Ok(Action::Return(0));
            };
            for (hwnd, x, y, cx, cy, flags) in list {
                if let Some(i) = m.classic.child(hwnd) {
                    let c = &mut m.classic.controls[i];
                    let nx = if flags & 2 != 0 { c.rect.left } else { x };
                    let ny = if flags & 2 != 0 { c.rect.top } else { y };
                    let (nw, nh) = if flags & 1 != 0 {
                        (c.rect.w(), c.rect.h())
                    } else {
                        (cx.clamp(0, 4096), cy.clamp(0, 4096))
                    };
                    c.rect = Rect::xywh(nx, ny, nw, nh);
                    if flags & 0x40 != 0 {
                        c.style |= 0x1000_0000;
                    }
                    if flags & 0x80 != 0 {
                        c.style &= !0x1000_0000;
                    }
                    m.classic.dirty = true;
                } else if let Ok(w) = m.gui.window_mut(hwnd) {
                    let nx = if flags & 2 != 0 { w.outer.left } else { x };
                    let ny = if flags & 2 != 0 { w.outer.top } else { y };
                    let nw = if flags & 1 != 0 {
                        w.outer.w()
                    } else {
                        cx.clamp(1, 4096)
                    };
                    let nh = if flags & 1 != 0 {
                        w.outer.h()
                    } else {
                        cy.clamp(1, 4096)
                    };
                    w.outer = Rect::xywh(nx, ny, nw, nh);
                    if flags & 0x40 != 0 {
                        w.visible = true;
                    }
                    if flags & 0x80 != 0 {
                        w.visible = false;
                    }
                    m.classic.dirty = true;
                }
            }
            1
        }
        "GetClipboardData" => {
            if m.win.clipboard.open_hwnd.is_none() {
                return crate::win::fail(m, 1418, 0).map(Action::Return);
            }
            let fmt = a[0];
            let bytes = if let Some(b) = m.win.clipboard.formats.get(&fmt) {
                b.clone()
            } else if fmt == 1 {
                if let Some(u16_bytes) = m.win.clipboard.formats.get(&13) {
                    let units: Vec<u16> = u16_bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&u| u != 0)
                        .collect();
                    let s = String::from_utf16_lossy(&units);
                    let mut out = s.into_bytes();
                    out.push(0);
                    out
                } else {
                    return Ok(Action::Return(0));
                }
            } else if fmt == 13 {
                if let Some(a_bytes) = m.win.clipboard.formats.get(&1) {
                    let end = a_bytes
                        .iter()
                        .position(|&b| b == 0)
                        .unwrap_or(a_bytes.len());
                    let s = String::from_utf8_lossy(&a_bytes[..end]);
                    s.encode_utf16()
                        .chain(std::iter::once(0))
                        .flat_map(u16::to_le_bytes)
                        .collect()
                } else {
                    return Ok(Action::Return(0));
                }
            } else {
                return Ok(Action::Return(0));
            };
            let ptr = m
                .heap
                .alloc(&mut m.memory, bytes.len().max(1) as u32, true)?;
            if ptr != 0 && !bytes.is_empty() {
                m.memory.write(ptr, &bytes)?;
            }
            ptr
        }
        "CallWindowProcA" => {
            if a[0] == 0 {
                return Ok(Action::Return(0));
            }
            if (0x7e00_0000..=0x7eff_ffff).contains(&a[0]) {
                return super::controls::invoke(m, "SendMessageA", &[a[1], a[2], a[3], a[4]])
                    .map(Action::Return);
            }
            return Ok(Action::Callback {
                addr: a[0],
                args: [a[1], a[2], a[3], a[4]],
                finish: |_, _, r| Ok(r),
            });
        }
        "AdjustWindowRectEx" => {
            let (style, has_menu, ex_style) = (a[1], a[2] != 0, a[3]);
            let b = classic::secondary_border(style);
            let mut r = Rect::read(&m.memory, a[0])?.inset(-b);
            if ex_style & 0x200 != 0 {
                r = r.inset(-classic::theme::EDGE_WIDTH);
            }
            if style & 0xc0_0000 == 0xc0_0000 {
                r.top -= classic::theme::CAPTION_HEIGHT;
            }
            if has_menu {
                r.top -= classic::theme::MENU_HEIGHT;
            }
            r.write(&mut m.memory, a[0])?;
            1
        }
        "ValidateRect" => {
            if a[0] != 0 {
                if let Some(i) = m.classic.child(a[0]) {
                    if a[1] == 0 {
                        m.classic.controls[i].invalid = None;
                        m.gui.remove_paint(a[0]);
                    } else if let Some(inv) = m.classic.controls[i].invalid {
                        let r = Rect::read(&m.memory, a[1])?;
                        if r.left <= inv.left
                            && r.top <= inv.top
                            && r.right >= inv.right
                            && r.bottom >= inv.bottom
                        {
                            m.classic.controls[i].invalid = None;
                            m.gui.remove_paint(a[0]);
                        }
                    }
                } else {
                    m.gui.remove_paint(a[0]);
                    if let Ok(w) = m.gui.window_mut(a[0]) {
                        w.invalid = None;
                    }
                }
            }
            1
        }
        "GetUpdateRect" => {
            let inv = if let Some(i) = m.classic.child(a[0]) {
                m.classic.controls[i].invalid.filter(|r| !r.empty())
            } else {
                m.gui
                    .window(a[0])
                    .ok()
                    .and_then(|w| w.invalid)
                    .filter(|r| !r.empty())
            };
            if let Some(r) = inv {
                if a[1] != 0 {
                    r.write(&mut m.memory, a[1])?;
                }
                1
            } else {
                if a[1] != 0 {
                    Rect::default().write(&mut m.memory, a[1])?;
                }
                0
            }
        }
        "WindowFromPoint" => {
            let (x, y) = (a[0] as i32, a[1] as i32);
            let mut hit = 0x10000u32;
            for &hwnd in m.gui.z_order.iter().rev() {
                if let Some(w) = m.gui.secondary.get(&hwnd) {
                    if w.visible && w.outer.contains(x, y) {
                        hit = hwnd;
                        break;
                    }
                }
            }
            if hit == 0x10000 {
                if let Some(w) = m.gui.window.as_ref() {
                    if w.visible && w.outer.contains(x, y) {
                        hit = w.hwnd;
                    }
                }
            }
            hit
        }
        "ChildWindowFromPointEx" => {
            let (parent, x, y, flags) = (a[0], a[1] as i32, a[2] as i32, a[3]);
            m.classic
                .controls
                .iter()
                .rev()
                .find(|c| {
                    c.parent == parent
                        && c.rect.contains(x, y)
                        && (flags & 1 == 0 || c.visible())
                        && (flags & 2 == 0 || c.style & 0x0800_0000 == 0)
                })
                .map_or(parent, |c| c.handle)
        }
        "ToAscii" => {
            let vk = a[0];
            let shift = (m.win.keys[0x10 / 8] & 1 != 0) || (m.win.keys[0xa0 / 8] & 1 != 0);
            let ch = match vk {
                0x41..=0x5a => Some(if shift { vk as u8 } else { vk as u8 + 32 }),
                0x30..=0x39 => Some(vk as u8),
                0x08 | 0x09 | 0x0d | 0x1b | 0x20 => Some(vk as u8),
                _ => None,
            };
            if let Some(b) = ch {
                if a[3] != 0 {
                    m.memory.write_u16(a[3], b as u16)?;
                }
                1
            } else {
                0
            }
        }
        "MessageBoxIndirectA" => {
            if a[0] == 0 {
                return Ok(Action::Return(0));
            }
            let hwnd = m.memory.read_u32(a[0] + 4)?;
            let text = m.memory.read_u32(a[0] + 12)?;
            let caption = m.memory.read_u32(a[0] + 16)?;
            let style = m.memory.read_u32(a[0] + 20)?;
            return super::controls::message_box(m, &[hwnd, text, caption, style], false);
        }
        "WaitForInputIdle" => 0,
        "MapDialogRect" => {
            if a[1] != 0 {
                let r = Rect::read(&m.memory, a[1])?;
                // Classic Win2000 MS Sans Serif 8pt dialog base units (6 x 13 px).
                Rect::new(
                    (r.left * 6) / 4,
                    (r.top * 13) / 8,
                    (r.right * 6) / 4,
                    (r.bottom * 13) / 8,
                )
                .write(&mut m.memory, a[1])?;
            }
            1
        }
        "FlashWindowEx" => 0,
        "GetWindowContextHelpId" => 0,
        "LockWindowUpdate" => 1,
        "CloseWindow" => {
            if let Ok(w) = m.gui.window_mut(a[0]) {
                w.visible = false;
                m.classic.dirty = true;
                1
            } else {
                0
            }
        }
        "CharToOemBuffA" => {
            let n = a[2] as usize;
            if a[0] != 0 && a[1] != 0 && n > 0 {
                let bytes = m.memory.bytes(a[0], n)?.to_vec();
                m.memory.write(a[1], &bytes)?;
            }
            1
        }
        "GetNextDlgTabItem" => {
            let (dlg, cur, prev) = (a[0], a[1], a[2] != 0);
            let tabs: Vec<u32> = m
                .classic
                .controls
                .iter()
                .filter(|c| {
                    (c.parent == dlg || c.parent == 0) && c.visible() && c.style & 0x10000 != 0
                })
                .map(|c| c.handle)
                .collect();
            if tabs.is_empty() {
                0
            } else if let Some(pos) = tabs.iter().position(|&h| h == cur) {
                let next = if prev {
                    (pos + tabs.len() - 1) % tabs.len()
                } else {
                    (pos + 1) % tabs.len()
                };
                tabs[next]
            } else {
                tabs[0]
            }
        }
        "RegisterHotKey" => 1,
        "ToUnicodeEx" => {
            let vk = a[0];
            let shift = (m.win.keys[0x10 / 8] & 1 != 0) || (m.win.keys[0xa0 / 8] & 1 != 0);
            let ch = match vk {
                0x41..=0x5a => Some(if shift { vk as u16 } else { vk as u16 + 32 }),
                0x30..=0x39 | 0x08 | 0x09 | 0x0d | 0x1b | 0x20 => Some(vk as u16),
                _ => None,
            };
            if let Some(u) = ch {
                if a[3] != 0 && a[4] > 0 {
                    m.memory.write_u16(a[3], u)?;
                }
                1
            } else {
                0
            }
        }
        "ExitWindowsEx" => crate::win::fail(m, 1314, 0)?, // ERROR_PRIVILEGE_NOT_HELD
        _ => return Err(format!("unimplemented API user32.dll!{name}")),
    };
    Ok(Action::Return(val))
}
