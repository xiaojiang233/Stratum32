use crate::{
    bridge::Action,
    classic::{secondary_border, secondary_rects, theme},
    gdi::{Bitmap, Rect},
    gui::*,
    Machine, Result, State, Yield,
};

const DESKTOP_HWND: u32 = 0x10000;

pub(super) fn argc(name: &str) -> Option<u32> {
    Some(match name {
        "GetDesktopWindow"
        | "GetActiveWindow"
        | "GetForegroundWindow"
        | "ReleaseCapture"
        | "WaitMessage" => 0,
        "GetKeyboardState"
        | "SetKeyboardState"
        | "GetAsyncKeyState"
        | "ShowCursor"
        | "SetCursor"
        | "IsWindow"
        | "IsWindowVisible"
        | "IsWindowEnabled"
        | "GetParent"
        | "SetActiveWindow"
        | "SetForegroundWindow"
        | "BringWindowToTop"
        | "GetCursorPos"
        | "SetCapture"
        | "GetDlgCtrlID" => 1,
        "GetWindowLongA" | "GetWindowLongW" | "GetAncestor" | "ClientToScreen"
        | "ScreenToClient" | "IsDlgButtonChecked" | "WINNLSEnableIME" => 2,
        "SetWindowLongA" | "SetWindowLongW" | "AdjustWindowRect" | "SetDlgItemTextA"
        | "SetDlgItemTextW" | "CheckDlgButton" | "GetClassInfoA" | "GetClassInfoW"
        | "GetClassInfoExA" | "GetClassInfoExW" => 3,
        "SystemParametersInfoA"
        | "PostMessageA"
        | "PostMessageW"
        | "GetDlgItemTextA"
        | "GetDlgItemTextW" => 4,
        "MoveWindow" => 6,
        "SetWindowPos" => 7,
        "RegisterClassA" | "RegisterClassW" | "RegisterClassExA" | "RegisterClassExW"
        | "UpdateWindow" | "DestroyWindow" | "TranslateMessage" | "DispatchMessageA"
        | "DispatchMessageW" | "PostQuitMessage" | "GetDC" | "GetSystemMetrics" => 1,
        "ShowWindow" | "GetClientRect" | "BeginPaint" | "EndPaint" | "ReleaseDC"
        | "LoadCursorA" | "LoadCursorW" | "LoadIconA" | "LoadIconW" | "KillTimer" => 2,
        "InvalidateRect" | "FillRect" => 3,
        "GetMessageA" | "GetMessageW" | "DefWindowProcA" | "DefWindowProcW" | "MessageBoxA"
        | "MessageBoxW" | "SetTimer" | "PostThreadMessageA" => 4,
        "PeekMessageA" | "PeekMessageW" | "MsgWaitForMultipleObjects" => 5,
        "CreateWindowExA" | "CreateWindowExW" => 12,
        _ => return super::controls::argc(name).or_else(|| super::win2k_user::argc(name)),
    })
}

fn register(m: &mut Machine, p: u32, ex: bool, wide: bool) -> Result<u32> {
    m.memory.bytes(p, if ex { 48 } else { 40 })?;
    if ex && m.memory.read_u32(p)? != 48 {
        return Ok(0);
    }
    let base = p + if ex { 4 } else { 0 };
    let proc = m.memory.read_u32(base + 4)?;
    let instance = m.memory.read_u32(base + 16)?;
    let background = m.memory.read_u32(base + 28)?;
    let menu_ptr = m.memory.read_u32(base + 32)?;
    let menu_res = if menu_ptr != 0 {
        Some(crate::rsrc::ResId::from_param(&m.memory, menu_ptr, wide)?)
    } else {
        None
    };
    let name = m.memory.string(m.memory.read_u32(base + 36)?, wide)?;
    if m.gui
        .classes
        .values()
        .any(|c| c.name.eq_ignore_ascii_case(&name))
        || proc == 0
        || m.gui.classes.len() >= 16384
    {
        return Ok(0);
    }
    let atom = 0xc000 + m.gui.classes.len() as u32;
    m.gui.classes.insert(
        atom,
        Class {
            name,
            proc,
            background,
            instance,
            menu_res,
        },
    );
    Ok(atom)
}

pub(super) fn client_origin_for(m: &Machine, hwnd: u32) -> Result<(i32, i32)> {
    if let Some(i) = m.classic.child(hwnd) {
        let c = &m.classic.controls[i];
        let (px, py) = client_origin_for(m, c.parent)?;
        return Ok((px + c.rect.left, py + c.rect.top));
    }
    if hwnd == 0 || m.gui.is_primary(hwnd) {
        let r = m.classic.client();
        Ok((r.left, r.top))
    } else {
        let w = m.gui.window(hwnd)?;
        let (_, _, c) = secondary_rects(w);
        Ok((c.left, c.top))
    }
}

fn find_dlg_item(m: &Machine, dlg: u32, id: u32) -> Option<usize> {
    m.classic
        .controls
        .iter()
        .position(|c| c.handle != 0 && c.id == id && (dlg == 0 || c.parent == dlg || c.parent == 0))
}

fn create_struct(m: &mut Machine, a: &[u32]) -> Result<u32> {
    // CREATESTRUCT is valid throughout WM_CREATE, including nested calls and yields.
    let cs = m.heap.alloc(&mut m.memory, 48, true)?;
    if cs == 0 {
        return Ok(0);
    }
    for (i, index) in [11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0]
        .into_iter()
        .enumerate()
    {
        m.memory.write_u32(cs + i as u32 * 4, a[index])?;
    }
    Ok(cs)
}

fn create(m: &mut Machine, a: &[u32], wide: bool) -> Result<Action> {
    if a[3] & 0x4000_0000 != 0 {
        let hwnd = super::controls::create(m, a, wide)?;
        let i = m.classic.child(hwnd).ok_or("missing child")?;
        let proc = m.classic.controls[i].proc;
        if proc == 0 {
            return Ok(Action::Return(hwnd));
        }
        let cs = create_struct(m, a)?;
        if cs == 0 {
            m.classic.discard_child(i, &mut m.gui);
            return Ok(Action::Return(0));
        }
        return Ok(Action::Callback {
            addr: proc,
            args: [hwnd, WM_CREATE, 0, cs],
            finish: created,
        });
    }
    let class = if a[1] <= 65535 {
        m.gui.classes.get(&a[1])
    } else {
        let name = m.memory.string(a[1], wide)?;
        m.gui
            .classes
            .values()
            .find(|c| c.name.eq_ignore_ascii_case(&name))
    };
    let Some(class) = class else {
        return Ok(Action::Return(0));
    };
    let (proc, background, class_inst, class_menu) = (
        class.proc,
        class.background,
        class.instance,
        class.menu_res.clone(),
    );
    let menu = if a[9] != 0 {
        a[9]
    } else if let Some(res) = class_menu {
        super::win2k_user::load_menu_res(m, class_inst, &res)?
    } else {
        0
    };
    let title = if a[2] == 0 {
        String::new()
    } else {
        let text = m.memory.string(a[2], wide)?;
        // Some localized executables have GBK window captions but still use
        // CP932 for filenames. Only try this fallback for mixed captions.
        if !wide
            && text
                .chars()
                .filter(|c| ('\u{ff61}'..='\u{ff9f}').contains(c))
                .count()
                >= 4
        {
            let bytes = encoding_rs::SHIFT_JIS.encode(&text).0;
            let (alt, _, invalid) = encoding_rs::GBK.decode(&bytes);
            if !invalid
                && alt
                    .chars()
                    .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
                    .count()
                    >= 4
            {
                alt.into_owned()
            } else {
                text
            }
        } else {
            text
        }
    };
    let mut width = if a[6] == 0x80000000 || a[6] == 0 {
        640
    } else {
        a[6] as i32
    };
    let mut height = if a[7] == 0x80000000 || a[7] == 0 {
        360
    } else {
        a[7] as i32
    };
    if a[3] & 0xc00000 == 0xc00000 {
        width = width.max(64);
        height = height.max(64);
    }
    let primary = m.gui.window.is_none();
    let (outer, bounds, mut bitmap) = if primary {
        let area = m.classic.setup(a[0], a[3], menu, width, height)?;
        let (cw, ch) = (area.w(), area.h());
        (
            m.classic.outer,
            Rect::new(0, 0, cw, ch),
            Bitmap::host(cw, ch)?,
        )
    } else {
        if m.gui.secondary.len() >= 64 {
            return Err("top-level window limit".into());
        }
        let sec_n = m.gui.secondary.len() as i32;
        let x = if a[4] == 0x80000000 {
            40 + (sec_n % 8) * 24
        } else {
            (a[4] as i32).clamp(0, 4096)
        };
        let y = if a[5] == 0x80000000 {
            40 + (sec_n % 8) * 24
        } else {
            (a[5] as i32).clamp(0, 4096)
        };
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err("invalid window extent".into());
        }
        let b = secondary_border(a[3]);
        let cap_h = if a[3] & 0xc00000 == 0xc00000 {
            theme::CAPTION_HEIGHT
        } else {
            0
        };
        let edge = if a[0] & 0x200 != 0 {
            theme::EDGE_WIDTH
        } else {
            0
        };
        let cw = width - b * 2 - edge * 2;
        let ch = height - b * 2 - cap_h - edge * 2;
        if cw <= 0 || ch <= 0 {
            return Err("window smaller than its non-client area".into());
        }
        m.classic.ensure_screen()?;
        let cur = m.classic.screen.as_ref().unwrap().layout;
        let need_w = cur.width.max((x + width).min(4096));
        let need_h = cur.height.max((y + height).min(4096));
        if need_w > cur.width || need_h > cur.height {
            m.classic.screen = Some(Bitmap::host(need_w, need_h)?);
        }
        (
            Rect::xywh(x, y, width, height),
            Rect::new(0, 0, cw, ch),
            Bitmap::host(cw, ch)?,
        )
    };
    if background != 0 {
        if let Some(c) = m.graphics.brush(background)? {
            bitmap
                .painter(&mut m.memory, None)?
                .fill(Rect::xywh(0, 0, bounds.w(), bounds.h()), c);
        }
    } else {
        bitmap
            .painter(&mut m.memory, None)?
            .fill(Rect::xywh(0, 0, bounds.w(), bounds.h()), theme::FACE);
    }
    let cs = create_struct(m, a)?;
    if cs == 0 {
        return Ok(Action::Return(0));
    }
    m.gui.sequence += 1;
    let hwnd = 0x10000 + m.gui.sequence;
    let win = Window {
        hwnd,
        owner: a[8],
        title,
        proc,
        background,
        style: a[3],
        ex_style: a[0],
        menu,
        outer,
        bounds,
        visible: a[3] & 0x10000000 != 0,
        enabled: a[3] & 0x08000000 == 0,
        destroying: false,
        invalid: Some(bounds),
        erase: true,
        longs: Default::default(),
    };
    if primary {
        m.graphics.front = Some(bitmap);
        m.gui.window = Some(win);
    } else {
        m.graphics.surfaces.insert(hwnd, bitmap);
        m.gui.secondary.insert(hwnd, win);
        m.gui.z_order.push(hwnd);
    }
    m.classic.dirty = true;
    Ok(Action::Callback {
        addr: proc,
        args: [hwnd, WM_CREATE, 0, cs],
        finish: created,
    })
}

fn show_chain(
    m: &mut Machine,
    call: &crate::bridge::Call,
    _: u32,
) -> Result<crate::bridge::InvokeOutcome> {
    let hwnd = call.args.first().copied().unwrap_or_default();
    if m.gui
        .pending_activate
        .last()
        .is_some_and(|&(h, _, _)| h == hwnd)
    {
        let (_, addr, args) = m.gui.pending_activate.pop().unwrap();
        return Ok(crate::bridge::InvokeOutcome::Next {
            addr,
            args: args.to_vec(),
            abi: crate::bridge::Abi::Stdcall,
        });
    }
    Ok(crate::bridge::InvokeOutcome::Done(0))
}

fn created(m: &mut Machine, args: [u32; 4], result: u32) -> Result<u32> {
    let hwnd = args[0];
    m.heap.free(args[3]);
    if let Some(i) = m.classic.child(hwnd) {
        if result == u32::MAX {
            m.classic.discard_child(i, &mut m.gui);
            return Ok(0);
        }
        let c = &m.classic.controls[i];
        if c.visible() && c.invalid.is_some() {
            m.gui.remove_paint(hwnd);
            m.gui
                .post([hwnd, WM_PAINT, 0, 0], (m.clock_us / 1000) as u32);
        }
        return Ok(hwnd);
    }
    if result == u32::MAX {
        discard(m, hwnd);
        return Ok(0);
    }
    let Ok(w) = m.gui.window(hwnd) else {
        return Ok(0);
    };
    if w.visible && w.invalid.is_some() {
        m.gui
            .post([hwnd, WM_PAINT, 0, 0], (m.clock_us / 1000) as u32);
    }
    Ok(hwnd)
}

pub(super) fn discard(m: &mut Machine, hwnd: u32) {
    if let Some(i) = m.classic.child(hwnd) {
        m.classic.discard_child(i, &mut m.gui);
        return;
    }
    if m.gui.window(hwnd).is_err() {
        return;
    }
    m.gui.discard_target(hwnd);
    for i in 0..m.classic.controls.len() {
        if m.classic.controls[i].parent == hwnd {
            m.classic.discard_child(i, &mut m.gui);
        }
    }
    if m.gui.is_primary(hwnd) {
        m.graphics
            .dcs
            .retain(|_, dc| dc.bitmap != 0 || dc.hwnd != 0);
        m.graphics.front = None;
        m.gui.window = None;
        if m.gui.secondary.is_empty() {
            m.classic = Default::default();
        } else {
            m.classic.dirty = true;
        }
    } else {
        m.graphics
            .dcs
            .retain(|_, dc| dc.bitmap != 0 || dc.hwnd != hwnd);
        m.graphics.surfaces.remove(&hwnd);
        m.gui.secondary.remove(&hwnd);
        m.gui.z_order.retain(|&h| h != hwnd);
        m.classic.dirty = true;
    }
}

fn destroy(m: &mut Machine, hwnd: u32, from_close: bool) -> Result<Action> {
    let (proc, destroying) = if let Some(i) = m.classic.child(hwnd) {
        let c = &mut m.classic.controls[i];
        if c.class_atom.is_none() || c.proc == 0 || (0x7e00_0000..=0x7eff_ffff).contains(&c.proc) {
            discard(m, hwnd);
            return Ok(Action::Return(u32::from(!from_close)));
        }
        (c.proc, &mut c.destroying)
    } else if let Ok(w) = m.gui.window_mut(hwnd) {
        (w.proc, &mut w.destroying)
    } else {
        return Ok(Action::Return(0));
    };
    if *destroying {
        return Ok(Action::Return(0));
    }
    *destroying = true;
    Ok(Action::Callback {
        addr: proc,
        args: [hwnd, WM_DESTROY, 0, 0],
        finish: if from_close {
            |m, args, _| {
                discard(m, args[0]);
                Ok(0)
            }
        } else {
            |m, args, _| {
                discard(m, args[0]);
                Ok(1)
            }
        },
    })
}

fn receive(m: &mut Machine, a: &[u32], peek: bool) -> Result<Action> {
    if m.sched.active_tid != crate::thread::MAIN_TID {
        let queue = m.thread_queue_mut();
        let Some(i) = queue
            .iter()
            .position(|msg| Gui::matches(msg, a[1], a[2], a[3]))
        else {
            if peek {
                m.state = State::Yield(Yield::Poll);
                return Ok(Action::Return(0));
            }
            return Ok(Action::Wait);
        };
        let msg = queue[i];
        if !peek || a[4] & 1 != 0 {
            queue.remove(i);
        }
        let [hwnd, id, wp, lp] = msg.fields;
        let bytes = m.memory.bytes_mut(a[0], 28)?;
        for (slot, v) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
            hwnd,
            id,
            wp,
            lp,
            msg.time,
            msg.point[0],
            msg.point[1],
        ]) {
            slot.copy_from_slice(&v.to_le_bytes());
        }
        return Ok(Action::Return((peek || id != WM_QUIT) as u32));
    }
    m.gui.tick(m.clock_us / 1000);
    let Some(i) = m
        .gui
        .queue
        .iter()
        .position(|msg| Gui::matches(msg, a[1], a[2], a[3]))
    else {
        if peek {
            // PeekMessage returns FALSE to the caller. Yield before its next instruction.
            m.state = State::Yield(Yield::Poll);
            return Ok(Action::Return(0));
        }
        return Ok(Action::Wait);
    };
    let msg = m.gui.queue[i];
    let [hwnd, id, wp, lp] = msg.fields;
    let bytes = m.memory.bytes_mut(a[0], 28)?;
    for (slot, v) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
        hwnd,
        id,
        wp,
        lp,
        msg.time,
        msg.point[0],
        msg.point[1],
    ]) {
        slot.copy_from_slice(&v.to_le_bytes());
    }
    if !peek || a[4] & 1 != 0 {
        m.gui.queue.remove(i);
    }
    Ok(Action::Return((peek || id != WM_QUIT) as u32))
}

fn dispatch(m: &mut Machine, p: u32) -> Result<Action> {
    m.memory.bytes(p, 28)?;
    let hwnd = m.memory.read_u32(p)?;
    let id = m.memory.read_u32(p + 4)?;
    let wp = m.memory.read_u32(p + 8)?;
    let lp = m.memory.read_u32(p + 12)?;
    if id == WM_TIMER && lp != 0 {
        return Ok(Action::Callback {
            addr: lp,
            args: [hwnd, id, wp, m.memory.read_u32(p + 16)?],
            finish: |_, _, _| Ok(0),
        });
    }
    if hwnd == 0 || id == WM_QUIT {
        return Ok(Action::Return(0));
    }
    if let Some(i) = m.classic.child(hwnd) {
        let proc = m.classic.controls[i].proc;
        if proc == 0 || (0x7e00_0000..=0x7eff_ffff).contains(&proc) {
            return super::controls::invoke(m, "SendMessageA", &[hwnd, id, wp, lp])
                .map(Action::Return);
        }
        return Ok(Action::Callback {
            addr: proc,
            args: [hwnd, id, wp, lp],
            finish: |_, _, v| Ok(v),
        });
    }
    let Ok(w) = m.gui.window(hwnd) else {
        return crate::win::fail(m, 1400, 0).map(Action::Return);
    };
    if w.proc == 0 {
        return Ok(Action::Return(0));
    }
    Ok(Action::Callback {
        addr: w.proc,
        args: [hwnd, id, wp, lp],
        finish: |_, _, v| Ok(v),
    })
}

fn begin_paint(m: &mut Machine, hwnd: u32, p: u32) -> Result<u32> {
    if let Some(i) = m.classic.child(hwnd) {
        let (parent, rect) = (m.classic.controls[i].parent, m.classic.controls[i].rect);
        let dc_hwnd = if parent == 0 || m.gui.is_primary(parent) {
            0
        } else {
            parent
        };
        let local = Rect::new(0, 0, rect.w(), rect.h());
        let paint_r = m.classic.controls[i].invalid.unwrap_or(local);
        m.classic.controls[i].invalid = None;
        let dc = m.graphics.create_dc_for(false, dc_hwnd, Some(rect))?;
        m.memory.bytes_mut(p, 64)?.fill(0);
        m.memory.write_u32(p, dc)?;
        paint_r.write(&mut m.memory, p + 8)?;
        m.gui.remove_paint(hwnd);
        m.classic.dirty = true;
        return Ok(dc);
    }
    let dc_hwnd = if m.gui.is_primary(hwnd) { 0 } else { hwnd };
    let Ok(w) = m.gui.window_mut(hwnd) else {
        return Ok(0);
    };
    let dirty = w.invalid.take().unwrap_or(Rect::new(0, 0, 0, 0));
    let erase = w.erase;
    let background = w.background;
    w.erase = false;
    let dc = m.graphics.create_dc_for(false, dc_hwnd, Some(dirty))?;
    m.memory.bytes_mut(p, 64)?.fill(0);
    m.memory.write_u32(p, dc)?;
    dirty.write(&mut m.memory, p + 8)?;
    if erase {
        if background != 0 {
            m.graphics.fill_rect(&mut m.memory, dc, dirty, background)?;
        } else {
            m.memory.write_u32(p + 4, 1)?;
        }
    }
    m.gui.remove_paint(hwnd);
    Ok(dc)
}

fn translate(m: &mut Machine, p: u32) -> Result<u32> {
    let hwnd = m.memory.read_u32(p)?;
    let id = m.memory.read_u32(p + 4)?;
    if id == WM_KEYDOWN {
        let vk = m.memory.read_u32(p + 8)?;
        let lp = m.memory.read_u32(p + 12)?;
        let ch = match vk {
            65..=90 => vk + 32,
            48..=57 | 8 | 9 | 13 | 27 | 32 => vk,
            _ => 0,
        };
        if ch != 0 {
            m.gui
                .post([hwnd, WM_CHAR, ch, lp], (m.clock_us / 1000) as u32);
        }
    }
    Ok(matches!(id, WM_KEYDOWN | WM_KEYUP) as u32)
}

pub(super) fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<Action> {
    let wide = name.ends_with('W');
    let h = a.first().copied().unwrap_or_default();
    let now = m.clock_us / 1000;
    // A popup may destroy itself in a nested callback while the caller still
    // holds its HWND. Stale handle queries are recoverable Win32 failures.
    if matches!(
        name,
        "GetWindowRect"
            | "GetClientRect"
            | "ClientToScreen"
            | "ScreenToClient"
            | "MoveWindow"
            | "SetWindowPos"
            | "BringWindowToTop"
            | "UpdateWindow"
            | "ShowWindow"
            | "EnableWindow"
            | "InvalidateRect"
            | "ValidateRect"
            | "SetTimer"
    ) && h != 0
        && h != DESKTOP_HWND
        && !m.gui.is_primary(h)
        && !m.gui.secondary.contains_key(&h)
        && m.classic.child(h).is_none()
    {
        return crate::win::fail(m, 1400, 0).map(Action::Return);
    }
    if matches!(name, "GetClientRect" | "ShowWindow" | "EnableWindow")
        && m.classic.child(h).is_some()
    {
        return super::controls::invoke(m, name, a).map(Action::Return);
    }
    if matches!(name, "SendMessageA" | "SendMessageW") {
        if let Some(i) = m.classic.child(h) {
            let proc = m.classic.controls[i].proc;
            if proc != 0 && !(0x7e00_0000..=0x7eff_ffff).contains(&proc) {
                return Ok(Action::Callback {
                    addr: proc,
                    args: [h, a[1], a[2], a[3]],
                    finish: |_, _, v| Ok(v),
                });
            }
        } else {
            if h == 0 {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            }
            let Ok(w) = m.gui.window(h) else {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            };
            return Ok(Action::Callback {
                addr: w.proc,
                args: [h, a[1], a[2], a[3]],
                finish: |_, _, v| Ok(v),
            });
        }
    }
    let value = match name {
        "GetDesktopWindow" => DESKTOP_HWND,
        "GetActiveWindow" | "GetForegroundWindow" => m.gui.top_visible().map_or(0, |w| w.hwnd),
        "SetActiveWindow" | "SetForegroundWindow" | "BringWindowToTop" => {
            if name == "BringWindowToTop" {
                if let Some(i) = m.classic.child(h) {
                    m.classic.raise_child(i);
                    return Ok(Action::Return(1));
                }
            }
            let prev = m.gui.top_visible().map_or(0, |w| w.hwnd);
            if h != 0 {
                m.gui.window(h)?;
                m.gui.bring_to_front(h);
                m.classic.dirty = true;
            }
            if name == "SetActiveWindow" {
                prev
            } else {
                1
            }
        }
        "IsWindow" => {
            (h == DESKTOP_HWND || m.gui.window(h).is_ok() || m.classic.child(h).is_some()) as u32
        }
        "IsWindowVisible" => {
            if let Some(i) = m.classic.child(h) {
                m.classic.controls[i].visible() as u32
            } else {
                m.gui.window(h).is_ok_and(|w| w.visible) as u32
            }
        }
        "IsWindowEnabled" => {
            if let Some(i) = m.classic.child(h) {
                (!m.classic.controls[i].disabled()) as u32
            } else {
                m.gui.window(h).is_ok_and(|w| w.enabled) as u32
            }
        }
        "EnableWindow" => {
            if h == 0 {
                return Ok(Action::Return(0));
            }
            let w = m.gui.window_mut(h)?;
            let was = !w.enabled;
            w.enabled = a[1] != 0;
            was as u32
        }
        "GetParent" => {
            if let Some(i) = m.classic.child(h) {
                m.classic.controls[i].parent
            } else {
                m.gui.window(h).map_or(0, |w| w.owner)
            }
        }
        "GetAncestor" => {
            if a[1] == 1 {
                if let Some(i) = m.classic.child(h) {
                    m.classic.controls[i].parent
                } else {
                    m.gui.window(h).map_or(0, |w| w.owner)
                }
            } else {
                let mut cur = h;
                for _ in 0..32 {
                    let next = if let Some(i) = m.classic.child(cur) {
                        m.classic.controls[i].parent
                    } else if let Ok(w) = m.gui.window(cur) {
                        w.owner
                    } else {
                        0
                    };
                    if next == 0 || next == cur {
                        break;
                    }
                    cur = next;
                }
                cur
            }
        }
        "SetCapture" => std::mem::replace(&mut m.gui.capture, h),
        "ReleaseCapture" => {
            m.gui.capture = 0;
            1
        }
        "ClientToScreen" | "ScreenToClient" => {
            let (ox, oy) = client_origin_for(m, h)?;
            let x = m.memory.read_u32(a[1])? as i32;
            let y = m.memory.read_u32(a[1] + 4)? as i32;
            let (nx, ny) = if name == "ClientToScreen" {
                (x + ox, y + oy)
            } else {
                (x - ox, y - oy)
            };
            m.memory.write_u32(a[1], nx as u32)?;
            m.memory.write_u32(a[1] + 4, ny as u32)?;
            1
        }
        "GetCursorPos" => {
            let top = m.gui.top_visible().map_or(0, |w| w.hwnd);
            let (ox, oy) = if top != 0 && !m.direct_primary() {
                client_origin_for(m, top)?
            } else {
                (0, 0)
            };
            m.memory.write_u32(h, (m.gui.point[0] as i32 + ox) as u32)?;
            m.memory
                .write_u32(h + 4, (m.gui.point[1] as i32 + oy) as u32)?;
            1
        }
        "PostMessageA" | "PostMessageW" => {
            if h == 0xffff {
                let mut targets: Vec<u32> = m.gui.window.iter().map(|w| w.hwnd).collect();
                targets.extend(m.gui.z_order.iter().copied());
                for target in targets {
                    m.gui.post([target, a[1], a[2], a[3]], now as u32);
                }
                1
            } else {
                let target = if h == 0 {
                    m.gui.top_visible().map_or(0, |w| w.hwnd)
                } else {
                    if m.classic.child(h).is_none() && m.gui.window(h).is_err() {
                        return crate::win::fail(m, 1400, 0).map(Action::Return);
                    }
                    h
                };
                if target != 0 {
                    m.gui.post([target, a[1], a[2], a[3]], now as u32);
                }
                1
            }
        }
        "GetDlgCtrlID" => m.classic.child(h).map_or(0, |i| m.classic.controls[i].id),
        "GetDlgItemTextA" | "GetDlgItemTextW" => {
            let Some(i) = find_dlg_item(m, h, a[1]) else {
                return Ok(Action::Return(0));
            };
            let s = m.classic.controls[i].text.clone();
            super::controls::write_text(m, &s, a[2], a[3], wide)?
        }
        "SetDlgItemTextA" | "SetDlgItemTextW" => {
            let Some(i) = find_dlg_item(m, h, a[1]) else {
                return Ok(Action::Return(0));
            };
            let text = if a[2] == 0 {
                String::new()
            } else {
                m.memory.string(a[2], wide)?
            };
            m.classic.controls[i].text = text;
            m.classic.controls[i].select(0, 0);
            m.classic.dirty = true;
            1
        }
        "IsDlgButtonChecked" => {
            find_dlg_item(m, h, a[1]).map_or(0, |i| m.classic.controls[i].checked as u32)
        }
        "CheckDlgButton" => {
            let Some(i) = find_dlg_item(m, h, a[1]) else {
                return Ok(Action::Return(0));
            };
            m.classic.controls[i].checked = a[2] != 0;
            m.classic.dirty = true;
            1
        }
        "GetKeyboardState" | "SetKeyboardState" => {
            let data = m.memory.bytes_mut(h, 256)?;
            for (k, x) in data.iter_mut().enumerate() {
                let bit = 1 << (k % 8);
                let byte = &mut m.win.keys[k / 8];
                if name == "GetKeyboardState" {
                    *x = if *byte & bit != 0 { 128 } else { 0 }
                } else {
                    *byte = (*byte & !bit) | if *x & 128 != 0 { bit } else { 0 }
                }
            }
            1
        }
        "GetAsyncKeyState" => {
            if h < 256 && m.win.keys[(h / 8) as usize] & (1 << (h % 8)) != 0 {
                0xffff8000
            } else {
                0
            }
        }
        "ShowCursor" => {
            m.win.show += if h != 0 { 1 } else { -1 };
            m.win.show as u32
        }
        "SetCursor" => std::mem::replace(&mut m.win.cursor, h),
        "WINNLSEnableIME" => 1,
        "GetWindowLongA" | "GetWindowLongW" => {
            if h == 0 {
                let _ = crate::win::fail(m, 1400, 0);
                0
            } else if let Some(i) = m.classic.child(h) {
                let c = &m.classic.controls[i];
                let idx = a[1] as i32;
                match idx {
                    -16 => c.style,
                    -12 => c.id,
                    -8 => c.parent,
                    -6 => m.base,
                    -4 => {
                        if c.proc != 0 {
                            c.proc
                        } else {
                            0x7e00_0000 | (h & 0x00ff_ffff)
                        }
                    }
                    _ => c.longs.get(&idx).copied().unwrap_or(0),
                }
            } else if let Ok(w) = m.gui.window(h) {
                let idx = a[1] as i32;
                match idx {
                    -20 => w.ex_style,
                    -16 => w.style,
                    -12 => w.menu,
                    -8 => w.owner,
                    -6 => m.base,
                    -4 => w.proc,
                    _ => w.longs.get(&idx).copied().unwrap_or(0),
                }
            } else {
                let _ = crate::win::fail(m, 1400, 0);
                0
            }
        }
        "SetWindowLongA" | "SetWindowLongW" => {
            let idx = a[1] as i32;
            let val = a[2];
            if let Some(i) = m.classic.child(h) {
                let c = &mut m.classic.controls[i];
                match idx {
                    -16 => {
                        m.classic.dirty = true;
                        std::mem::replace(&mut c.style, val)
                    }
                    -12 => std::mem::replace(&mut c.id, val),
                    -4 => {
                        let prev = std::mem::replace(&mut c.proc, val);
                        if prev != 0 {
                            prev
                        } else {
                            0x7e00_0000 | (h & 0x00ff_ffff)
                        }
                    }
                    _ => c.longs.insert(idx, val).unwrap_or(0),
                }
            } else {
                let primary = m.gui.is_primary(h);
                let w = m.gui.window_mut(h)?;
                match idx {
                    -20 => std::mem::replace(&mut w.ex_style, val),
                    -16 => {
                        if primary {
                            m.classic.style = val;
                        }
                        m.classic.dirty = true;
                        std::mem::replace(&mut w.style, val)
                    }
                    -12 => std::mem::replace(&mut w.menu, val),
                    -8 => std::mem::replace(&mut w.owner, val),
                    -4 => std::mem::replace(&mut w.proc, val),
                    _ => w.longs.insert(idx, val).unwrap_or(0),
                }
            }
        }
        "AdjustWindowRect" => {
            let style = a[1];
            let b = if style & 0x40000 != 0 {
                4
            } else if style & 0x400000 != 0 {
                3
            } else {
                (style & 0x800000 != 0) as i32
            };
            let mut r = Rect::read(&m.memory, h)?.inset(-b);
            if style & 0xc00000 == 0xc00000 {
                r.top -= theme::CAPTION_HEIGHT
            }
            if a[2] != 0 {
                r.top -= theme::MENU_HEIGHT
            }
            r.write(&mut m.memory, h)?;
            1
        }
        "SystemParametersInfoA" => match h {
            48 => {
                let (w, hgt) = m.desktop_size();
                Rect::new(0, 0, w, hgt).write(&mut m.memory, a[2])?;
                1
            }
            _ => 0,
        },
        "MoveWindow" | "SetWindowPos" => {
            let off = (name == "SetWindowPos") as usize;
            let flags = if off == 1 { a[6] } else { 0 };
            if let Some(i) = m.classic.child(h) {
                let c = &mut m.classic.controls[i];
                let (nx, ny) = if flags & 2 != 0 {
                    (c.rect.left, c.rect.top)
                } else {
                    (a[1 + off] as i32, a[2 + off] as i32)
                };
                let (nw, nh) = if flags & 1 != 0 {
                    (c.rect.w(), c.rect.h())
                } else {
                    (
                        (a[3 + off] as i32).clamp(0, 4096),
                        (a[4 + off] as i32).clamp(0, 4096),
                    )
                };
                let old_rect = c.rect;
                // A reposition using the closed height from GetWindowRect must
                // leave the associated dropdown list at its requested extent.
                let nh = if c.kind == crate::classic::Kind::ComboBox
                    && c.style & 3 != 1
                    && nh == c.window_rect().h()
                {
                    old_rect.h()
                } else {
                    nh
                };
                c.rect = Rect::xywh(nx, ny, nw, nh);
                if flags & 0x40 != 0 {
                    c.style |= 0x1000_0000;
                } else if flags & 0x80 != 0 {
                    c.style &= !0x1000_0000;
                }
                if nw > 0
                    && nh > 0
                    && (c.rect.w() != old_rect.w()
                        || c.rect.h() != old_rect.h()
                        || flags & 0x40 != 0)
                {
                    c.invalid = Some(Rect::xywh(0, 0, nw, nh));
                }
                if off == 1 && flags & 4 == 0 && (a[1] == 0 || a[1] == u32::MAX) {
                    m.classic.raise_child(i);
                }
                m.classic.dirty = true;
                return Ok(Action::Return(1));
            }
            if h == 0 {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            }
            m.gui.window(h)?;
            if m.gui.is_primary(h) {
                let (w, hgt) = if flags & 1 != 0 {
                    (m.classic.outer.w(), m.classic.outer.h())
                } else {
                    (a[3 + off] as i32, a[4 + off] as i32)
                };
                if w == 0 || hgt == 0 {
                    // A zero-area window is legal during exclusive mode teardown.
                    // Keep the existing backing store until resize or destruction.
                    m.gui.window.as_mut().unwrap().bounds = Rect::default();
                } else if w != m.classic.outer.w()
                    || hgt != m.classic.outer.h()
                    || m.gui.window(h)?.bounds.empty()
                {
                    let r = m.classic.setup(
                        m.gui.window(h)?.ex_style,
                        m.classic.style,
                        m.classic.menu,
                        w,
                        hgt,
                    )?;
                    m.graphics.front = Some(Bitmap::host(r.w(), r.h())?);
                    let win = m.gui.window.as_mut().unwrap();
                    win.outer = m.classic.outer;
                    win.bounds = Rect::xywh(0, 0, r.w(), r.h());
                    m.gui.invalidate(h, None, true, now as u32);
                }
                if flags & 0x40 != 0 {
                    m.gui.window.as_mut().unwrap().visible = true;
                } else if flags & 0x80 != 0 {
                    m.gui.window.as_mut().unwrap().visible = false;
                }
            } else {
                let (old_outer, style, ex_style) = {
                    let win = m.gui.window(h)?;
                    (win.outer, win.style, win.ex_style)
                };
                let (nx, ny) = if flags & 2 != 0 {
                    (old_outer.left, old_outer.top)
                } else {
                    (a[1 + off] as i32, a[2 + off] as i32)
                };
                let (nw, nh) = if flags & 1 != 0 {
                    (old_outer.w(), old_outer.h())
                } else {
                    (a[3 + off] as i32, a[4 + off] as i32)
                };
                if nw > 0 && nh > 0 {
                    let b = secondary_border(style);
                    let cap_h = if style & 0xc00000 == 0xc00000 {
                        theme::CAPTION_HEIGHT
                    } else {
                        0
                    };
                    let edge = if ex_style & 0x200 != 0 {
                        theme::EDGE_WIDTH
                    } else {
                        0
                    };
                    let cw = (nw - b * 2 - edge * 2).max(1);
                    let ch = (nh - b * 2 - cap_h - edge * 2).max(1);
                    let win = m.gui.window_mut(h)?;
                    let resized = cw != win.bounds.w() || ch != win.bounds.h();
                    win.outer = Rect::xywh(nx, ny, nw, nh);
                    win.bounds = Rect::xywh(0, 0, cw, ch);
                    let (bg_idx, is_child_dlg) = {
                        let win = m.gui.window(h)?;
                        (win.background, win.style & 0x4000_0000 != 0)
                    };
                    if resized {
                        let bmp = if is_child_dlg {
                            Bitmap::host_transparent(cw, ch)?
                        } else {
                            let mut b = Bitmap::host(cw, ch)?;
                            let fill = if bg_idx != 0 {
                                m.graphics.brush(bg_idx)?.unwrap_or(theme::FACE)
                            } else {
                                theme::FACE
                            };
                            b.painter(&mut m.memory, None)?
                                .fill(Rect::xywh(0, 0, cw, ch), fill);
                            b
                        };
                        m.graphics.surfaces.insert(h, bmp);
                        m.gui.invalidate(h, None, true, now as u32);
                    }
                    m.classic.ensure_screen()?;
                    let cur = m.classic.screen.as_ref().unwrap().layout;
                    let need_w = cur.width.max((nx + nw).clamp(1, 4096));
                    let need_h = cur.height.max((ny + nh).clamp(1, 4096));
                    if need_w > cur.width || need_h > cur.height {
                        m.classic.screen = Some(Bitmap::host(need_w, need_h)?);
                    }
                }
                if flags & 0x40 != 0 {
                    m.gui.window_mut(h)?.visible = true;
                } else if flags & 0x80 != 0 {
                    m.gui.window_mut(h)?.visible = false;
                }
                if off == 1 && flags & 4 == 0 && matches!(a[1], 0 | u32::MAX) {
                    m.gui.bring_to_front(h);
                }
                m.classic.dirty = true;
            }
            1
        }
        "RegisterClassA" | "RegisterClassW" | "RegisterClassExA" | "RegisterClassExW" => {
            register(m, h, name.contains("Ex"), wide)?
        }
        "GetClassInfoA" | "GetClassInfoW" | "GetClassInfoExA" | "GetClassInfoExW" => {
            let ex = name.contains("Ex");
            let out = a[2];
            if out == 0 {
                return Ok(Action::Return(0));
            }
            let found = if a[1] <= 65535 {
                m.gui
                    .classes
                    .get(&a[1])
                    .map(|c| (c.proc, c.background, c.instance))
            } else {
                let cname = m.memory.string(a[1], wide)?;
                m.gui
                    .classes
                    .values()
                    .find(|c| c.name.eq_ignore_ascii_case(&cname))
                    .map(|c| (c.proc, c.background, c.instance))
                    .or_else(|| {
                        matches!(
                            cname.to_ascii_uppercase().as_str(),
                            "BUTTON"
                                | "EDIT"
                                | "STATIC"
                                | "LISTBOX"
                                | "COMBOBOX"
                                | "SCROLLBAR"
                                | "MDICLIENT"
                                | "SYSTREEVIEW32"
                                | "SYSLISTVIEW32"
                                | "MSCTLS_STATUSBAR32"
                                | "TOOLBARWINDOW32"
                                | "MSCTLS_PROGRESS32"
                                | "MSCTLS_TRACKBAR32"
                        )
                        .then_some((0, 0, 0))
                    })
            };
            let Some((proc, bg, inst)) = found else {
                return crate::win::fail(m, 1411, 0).map(Action::Return); // ERROR_CLASS_DOES_NOT_EXIST
            };
            let sz = if ex { 48 } else { 40 };
            m.memory.bytes_mut(out, sz)?.fill(0);
            if ex {
                m.memory.write_u32(out, 48)?;
            }
            let base = out + if ex { 4 } else { 0 };
            m.memory.write_u32(base + 4, proc)?;
            m.memory.write_u32(base + 16, inst)?;
            m.memory.write_u32(base + 28, bg)?;
            m.memory.write_u32(base + 36, a[1])?;
            1
        }
        "CreateWindowExA" | "CreateWindowExW" => return create(m, a, wide),
        "ShowWindow" => {
            if h == 0 {
                return Ok(Action::Return(0));
            }
            if let Some(i) = m.classic.child(h) {
                let c = &mut m.classic.controls[i];
                let was = c.style & 0x1000_0000 != 0;
                if a[1] != 0 {
                    c.style |= 0x1000_0000;
                    if !was && c.rect.w() > 0 && c.rect.h() > 0 {
                        c.invalid = Some(Rect::xywh(0, 0, c.rect.w(), c.rect.h()));
                        if c.proc != 0 && !(0x7e00_0000..=0x7eff_ffff).contains(&c.proc) {
                            m.gui.post([h, WM_PAINT, 0, 0], now as u32);
                        }
                    }
                } else {
                    c.style &= !0x1000_0000;
                    c.invalid = None;
                    m.gui.remove_paint(h);
                }
                m.classic.dirty = true;
                return Ok(Action::Return(was as u32));
            }
            let primary = m.gui.is_primary(h);
            let Ok(w) = m.gui.window_mut(h) else {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            };
            m.classic.dirty = true;
            let was = w.visible;
            w.visible = a[1] != 0;
            let bounds = w.bounds;
            let visible = w.visible;
            let proc_addr = w.proc;
            if visible {
                if !was {
                    let bmp = if primary {
                        m.graphics.front.as_mut()
                    } else {
                        m.graphics.surfaces.get_mut(&h)
                    };
                    if let Some(bmp) = bmp {
                        bmp.dirty = Some(bounds);
                    }
                }
                if !primary {
                    m.gui.bring_to_front(h);
                }
                m.gui.invalidate(h, None, true, now as u32);
                if !was && proc_addr != 0 {
                    let lp = (bounds.w() as u32 & 0xffff) | ((bounds.h() as u32 & 0xffff) << 16);
                    if !matches!(a[1], 4 | 8) {
                        m.gui
                            .pending_activate
                            .push((h, proc_addr, [h, 0x0005, 0, lp]));
                        m.gui
                            .pending_activate
                            .push((h, proc_addr, [h, WM_ACTIVATE, 1, 0]));
                        return Ok(Action::Invoke {
                            addr: proc_addr,
                            args: vec![h, WM_ACTIVATEAPP, 1, 0],
                            abi: crate::bridge::Abi::Stdcall,
                            finish: show_chain,
                        });
                    }
                    return Ok(Action::Callback {
                        addr: proc_addr,
                        args: [h, 0x0005, 0, lp], // WM_SIZE SIZE_RESTORED
                        finish: |_, _, _| Ok(0),  // was == false
                    });
                }
            } else {
                m.gui.remove_paint(h);
            }
            was as u32
        }
        "WaitMessage" => {
            if m.gui.queue.is_empty() {
                m.state = State::Yield(Yield::Message);
            }
            1
        }
        "UpdateWindow" => {
            if h == 0 {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            }
            if let Some(i) = m.classic.child(h) {
                let c = &m.classic.controls[i];
                let has_paint = c.invalid.is_some()
                    || m.gui
                        .queue
                        .iter()
                        .any(|msg| msg.fields[0] == h && msg.fields[1] == WM_PAINT);
                if c.visible()
                    && c.proc != 0
                    && !(0x7e00_0000..=0x7eff_ffff).contains(&c.proc)
                    && has_paint
                {
                    let addr = c.proc;
                    m.gui.remove_paint(h);
                    return Ok(Action::Callback {
                        addr,
                        args: [h, WM_PAINT, 0, 0],
                        finish: |_, _, _| Ok(1),
                    });
                }
                m.classic.dirty = true;
                return Ok(Action::Return(1));
            }
            let Ok(w) = m.gui.window(h) else {
                return crate::win::fail(m, 1400, 0).map(Action::Return);
            };
            if w.visible && w.invalid.is_some() && w.proc != 0 {
                let addr = w.proc;
                m.gui.remove_paint(h);
                return Ok(Action::Callback {
                    addr,
                    args: [h, WM_PAINT, 0, 0],
                    finish: |_, _, _| Ok(1),
                });
            }
            1
        }
        "DestroyWindow" => return destroy(m, h, false),
        "PostQuitMessage" => {
            m.gui.post([0, WM_QUIT, h, 0], now as u32);
            0
        }
        "GetMessageA" | "GetMessageW" => return receive(m, a, false),
        "PeekMessageA" | "PeekMessageW" => return receive(m, a, true),
        "PostThreadMessageA" => m.post_thread_message(a[0], [0, a[1], a[2], a[3]]) as u32,
        "MsgWaitForMultipleObjects" => {
            let count = a[0] as usize;
            if count > 64 {
                return Err("too many wait handles".into());
            }
            let mut handles = Vec::with_capacity(count);
            for i in 0..count {
                handles.push(m.memory.read_u32(a[1] + i as u32 * 4)?);
            }
            return Ok(Action::Block {
                handles,
                msg_queue: a[4] != 0,
                wait_all: false,
                timeout_ms: a[3],
            });
        }
        "TranslateMessage" => translate(m, h)?,
        "DispatchMessageA" | "DispatchMessageW" => return dispatch(m, h),
        "DefWindowProcA" | "DefWindowProcW" => {
            match a[1] {
                WM_CLOSE => return destroy(m, h, true),
                WM_PAINT => {
                    if let Some(i) = m.classic.child(h) {
                        m.classic.controls[i].invalid = None;
                    } else if let Ok(w) = m.gui.window_mut(h) {
                        w.invalid = None;
                    }
                    m.gui.remove_paint(h);
                }
                _ => {}
            }
            0
        }
        "GetClientRect" => {
            if h == DESKTOP_HWND {
                let (w, hgt) = m.desktop_size();
                Rect::new(0, 0, w, hgt).write(&mut m.memory, a[1])?;
            } else {
                m.gui.window(h)?.bounds.write(&mut m.memory, a[1])?;
            }
            1
        }
        "InvalidateRect" => {
            if let Some(i) = m.classic.child(h) {
                let (rect, proc, vis) = {
                    let c = &m.classic.controls[i];
                    (c.rect, c.proc, c.visible())
                };
                let bounds = Rect::xywh(0, 0, rect.w(), rect.h());
                let area = if a[1] != 0 {
                    Rect::read(&m.memory, a[1])?.intersection(bounds)
                } else {
                    bounds
                };
                if !area.empty() {
                    let c = &mut m.classic.controls[i];
                    c.invalid = Some(c.invalid.map_or(area, |old| old.union(area)));
                    if vis
                        && proc != 0
                        && !(0x7e00_0000..=0x7eff_ffff).contains(&proc)
                        && !m
                            .gui
                            .queue
                            .iter()
                            .any(|msg| msg.fields[0] == h && msg.fields[1] == WM_PAINT)
                    {
                        m.gui.post([h, WM_PAINT, 0, 0], now as u32);
                    }
                    m.classic.dirty = true;
                }
                return Ok(Action::Return(1));
            }
            let hwnd = if h == 0 {
                m.gui.window.as_ref().ok_or("no window")?.hwnd
            } else {
                h
            };
            m.gui.window(hwnd)?;
            let area = if a[1] != 0 {
                Some(Rect::read(&m.memory, a[1])?)
            } else {
                None
            };
            m.gui.invalidate(hwnd, area, a[2] != 0, now as u32);
            1
        }
        "BeginPaint" => begin_paint(m, h, a[1])?,
        "EndPaint" => {
            if m.classic.child(h).is_none() {
                m.gui.window(h)?;
            }
            m.graphics.release(m.memory.read_u32(a[1])?, false) as u32
        }
        "GetDC" => {
            let target = if let Some(i) = m.classic.child(h) {
                m.classic.controls[i].parent
            } else {
                h
            };
            let dc_hwnd = if target == 0 || target == DESKTOP_HWND || m.gui.is_primary(target) {
                0
            } else {
                m.gui.window(target)?;
                target
            };
            if dc_hwnd == 0 && m.graphics.front.is_none() {
                m.graphics.create_dc(true, None)?
            } else {
                m.graphics.create_dc_for(false, dc_hwnd, None)?
            }
        }
        "ReleaseDC" => {
            let ok = m.graphics.release(a[1], false) || m.graphics.release(a[1], true);
            ok as u32
        }
        "FillRect" => super::gdi32::invoke(m, name, a)?,
        "MessageBoxA" | "MessageBoxW" => return super::controls::message_box(m, a, wide),
        "LoadCursorA" | "LoadCursorW" | "LoadIconA" | "LoadIconW" => {
            if a[1] > 65535 && (h == 0 || h == m.base) {
                let (base, rsrc) = m.module_rsrc(h);
                let id = crate::rsrc::ResId::from_param(&m.memory, a[1], wide)?;
                let kind = if name.starts_with("LoadCursor") {
                    crate::rsrc::RT_GROUP_CURSOR
                } else {
                    crate::rsrc::RT_GROUP_ICON
                };
                if crate::rsrc::find_resource(
                    &m.memory,
                    base,
                    rsrc,
                    &crate::rsrc::ResId::Id(kind),
                    &id,
                    0,
                )
                .is_none()
                {
                    return Ok(Action::Return(0));
                }
            }
            if name.starts_with("LoadCursor") {
                0x51000000 | (a[1] & 0xffff)
            } else {
                0x52000000 | (a[1] & 0xffff)
            }
        }
        "GetSystemMetrics" => match h {
            0 | 16 | 61 | 78 => m.desktop_size().0 as u32,
            1 | 17 | 62 | 79 => m.desktop_size().1 as u32,
            2 | 3 | 9 | 10 | 20 | 21 => theme::SCROLL_SIZE as u32,
            4 => theme::CAPTION_HEIGHT as u32,
            5 | 6 => 1,
            7 | 8 => 3,
            11..=14 => 32,
            15 => theme::MENU_HEIGHT as u32,
            30 => 16,
            31 => 14,
            19 | 80 => 1,
            23 | 41 | 42 | 67 | 70 | 73..=77 | 82 | 83 | 86 | 87 => 0,
            32 | 33 => theme::FRAME_WIDTH as u32,
            43 => 3,
            45 | 46 => theme::EDGE_WIDTH as u32,
            49 | 50 => 16,
            _ => 0,
        },
        "SetTimer" => {
            if h != 0 && m.classic.child(h).is_none() {
                m.gui.window(h)?;
            }
            let id = if (h == 0 || a[1] == 0) && !m.gui.timers.contains_key(&(h, a[1])) {
                if a[1] != 0 {
                    a[1]
                } else {
                    (1..=4096)
                        .find(|&i| !m.gui.timers.contains_key(&(h, i)))
                        .ok_or("timer limit")?
                }
            } else {
                a[1]
            };
            if m.gui.timers.len() >= 4096 {
                return Err("timer limit".into());
            }
            let period = a[2].clamp(10, 0x7fffffff) as u64;
            m.gui.timers.insert(
                (h, id),
                Timer {
                    period,
                    next: now + period,
                    proc: a[3],
                },
            );
            id
        }
        "KillTimer" => m.gui.timers.remove(&(h, a[1])).is_some() as u32,
        _ if super::win2k_user::argc(name).is_some() => {
            return super::win2k_user::invoke(m, name, a)
        }
        _ => return super::controls::invoke(m, name, a).map(Action::Return),
    };
    Ok(Action::Return(value))
}
