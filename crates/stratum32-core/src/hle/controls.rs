use crate::{
    bridge::Action,
    classic::{
        theme::{self, Edge},
        Control, Dialog, Item, Kind,
    },
    gdi::{Bitmap, Rect},
    Machine, Result,
};

pub(super) fn argc(name: &str) -> Option<u32> {
    Some(match name {
        "CreateMenu" | "CreatePopupMenu" | "GetFocus" => 0,
        "GetSysColor" | "GetSysColorBrush" | "SetFocus" | "DestroyMenu" => 1,
        "EnableWindow" | "GetWindowRect" | "GetDlgItem" | "SetWindowTextA" | "SetWindowTextW"
        | "GetScrollPos" => 2,
        "GetWindowTextA" | "GetWindowTextW" => 3,
        "DrawEdge" | "AppendMenuA" | "AppendMenuW" | "SendMessageA" | "SendMessageW"
        | "SetScrollPos" => 4,
        "SetScrollRange" => 5,
        _ => return None,
    })
}
pub(super) fn control_kind(class: &str, atom: u32) -> Option<Kind> {
    Some(match (class, atom) {
        ("BUTTON", _) | (_, 0x80) => Kind::Button,
        ("EDIT", _) | (_, 0x81) => Kind::Edit,
        ("STATIC", _) | (_, 0x82) => Kind::Static,
        ("LISTBOX", _) | (_, 0x83) => Kind::ListBox,
        ("SCROLLBAR", _) | (_, 0x84) => Kind::Scroll,
        ("COMBOBOX", _) | (_, 0x85) => Kind::ComboBox,
        ("MSCTLS_PROGRESS32", _) => Kind::Progress,
        ("MSCTLS_TRACKBAR32", _) => Kind::TrackBar,
        ("SYSTREEVIEW32", _) => Kind::TreeView,
        ("SYSLISTVIEW32", _) => Kind::ListView,
        ("MSCTLS_STATUSBAR32", _) => Kind::StatusBar,
        ("TOOLBARWINDOW32", _) => Kind::ToolBar,
        _ => return None,
    })
}

pub(super) fn create(m: &mut Machine, a: &[u32], wide: bool) -> Result<u32> {
    m.gui.window(a[8])?;
    let class = if a[1] < 65536 {
        String::new()
    } else {
        m.memory.string(a[1], wide)?.to_uppercase()
    };
    let (kind, class_atom, proc) = if let Some(kind) = control_kind(&class, a[1]) {
        (kind, None, 0)
    } else {
        let Some((&atom, registered)) = m.gui.classes.iter().find(|&(&atom, c)| {
            if a[1] < 65536 {
                atom == a[1]
            } else {
                c.name.eq_ignore_ascii_case(&class)
            }
        }) else {
            return Err(format!("unsupported child class {class}"));
        };
        (Kind::Static, Some(atom), registered.proc)
    };
    if m.classic.controls.len() >= 1024 {
        return Err("child window limit".into());
    }
    let text = if a[2] != 0 {
        m.memory.string(a[2], wide)?
    } else {
        String::new()
    };
    let rect = Rect::xywh(
        (a[4] as i32).clamp(-32768, 32767),
        (a[5] as i32).clamp(-32768, 32767),
        a[6].min(4096) as i32,
        a[7].min(4096) as i32,
    );
    m.classic.ensure_screen()?;
    let handle = 0x20000 + m.classic.controls.len() as u32;
    m.classic.push_child(Control {
        kind,
        rect,
        handle,
        parent: a[8],
        id: a[9],
        style: a[3],
        text,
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
        proc,
        class_atom,
        destroying: false,
        longs: Default::default(),
        invalid: (a[3] & 0x1000_0000 != 0 && rect.w() > 0 && rect.h() > 0)
            .then(|| Rect::xywh(0, 0, rect.w(), rect.h())),
    });
    Ok(handle)
}

pub(super) fn message_box(m: &mut Machine, a: &[u32], wide: bool) -> Result<Action> {
    let ui = &mut m.classic;
    if let Some(value) = ui.reply.take() {
        if let Some(previous) = ui.dialog.take().and_then(|dialog| dialog.previous_screen) {
            ui.screen = Some(previous);
        }
        ui.dirty = true;
        if ui.outer.empty() {
            ui.screen = None;
        }
        return Ok(Action::Return(value));
    }
    if ui.dialog.is_none() {
        let text = if a[1] != 0 {
            m.memory.string(a[1], wide)?
        } else {
            String::new()
        };
        let title = if a[2] != 0 {
            m.memory.string(a[2], wide)?
        } else {
            "Error".into()
        };
        ui.ensure_screen()?;
        let layout = ui.screen.as_ref().unwrap().layout;
        let width = layout.width.max(420);
        let mut dialog = Dialog::new(title, text, a[3], width, layout.height);
        let height = layout.height.max(dialog.bounds.bottom + 10);
        if width != layout.width || height != layout.height {
            dialog.previous_screen = ui.screen.replace(Bitmap::host(width, height)?);
        }
        ui.dialog = Some(dialog);
        ui.reset_capture();
    }
    Ok(Action::Wait)
}

pub(super) fn write_text(
    m: &mut Machine,
    text: &str,
    p: u32,
    count: u32,
    wide: bool,
) -> Result<u32> {
    if count == 0 {
        return Ok(0);
    }
    if wide {
        let mut units: Vec<u16> = text.encode_utf16().take(count as usize - 1).collect();
        units.push(0);
        let data: Vec<u8> = units.iter().flat_map(|v| v.to_le_bytes()).collect();
        m.memory.write(p, &data)?;
        Ok(units.len() as u32 - 1)
    } else {
        let n = text.len().min(count as usize - 1);
        let dst = m.memory.bytes_mut(p, n + 1)?;
        dst[..n].copy_from_slice(&text.as_bytes()[..n]);
        dst[n] = 0;
        Ok(n as u32)
    }
}

pub(super) fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<u32> {
    let wide = name.ends_with('W');
    let h = a.first().copied().unwrap_or_default();
    let ui = &mut m.classic;
    let idx = ui.child(h);
    let val = match name {
        "GetSysColor" => theme::system_color(h)?,
        "GetSysColorBrush" => {
            theme::system_color(h)?;
            h + 1
        }
        "DrawEdge" => {
            let rect = Rect::read(&m.memory, a[1])?;
            if [rect.left, rect.top, rect.right, rect.bottom]
                .iter()
                .any(|v| v.unsigned_abs() > 65535)
            {
                return Err("edge coordinates out of range".into());
            }
            let edge = match a[2] {
                5 => Edge::Raised,
                10 => Edge::Sunken,
                6 => Edge::Etched,
                _ => return Err("unsupported edge".into()),
            };
            if a[3] & 15 != 15 {
                return Err("DrawEdge requires BF_RECT".into());
            }
            let mut p = m.graphics.paint(&mut m.memory, h)?;
            p.draw_edge(rect, edge);
            if a[3] & 0x800 != 0 {
                p.fill(rect.inset(2), theme::FACE);
            }
            if a[3] & 0x2000 != 0 {
                rect.inset(2).write(&mut m.memory, a[1])?;
            }
            1
        }
        "CreateMenu" | "CreatePopupMenu" => {
            let id = (0x30000..0x31000)
                .find(|i| !ui.menus.contains_key(i))
                .ok_or("menu limit")?;
            ui.menus.insert(id, Vec::new());
            id
        }
        "DestroyMenu" => {
            ui.dirty = true;
            ui.menus.remove(&h).is_some() as u32
        }
        "AppendMenuA" | "AppendMenuW" => {
            let name = if a[3] == 0 {
                String::new()
            } else {
                m.memory.string(a[3], wide)?.replace('&', "")
            };
            let items = ui.menus.get_mut(&h).ok_or("invalid HMENU")?;
            if items.len() >= 128 || name.len() > 256 {
                return Err("menu too large".into());
            }
            items.push(Item {
                command: a[2],
                flags: a[1],
                name,
            });
            ui.dirty = true;
            1
        }
        "GetWindowRect" => {
            let rect = if let Some(i) = idx {
                let c = &ui.controls[i];
                let area = if m.gui.is_primary(c.parent) || c.parent == 0 {
                    ui.client()
                } else {
                    super::super::classic::secondary_rects(m.gui.window(c.parent)?).2
                };
                c.window_rect().offset(area.left, area.top)
            } else if h == 0x10000 {
                let (w, hgt) = m.desktop_size();
                Rect::new(0, 0, w, hgt)
            } else if m.gui.is_primary(h) {
                ui.outer
            } else {
                m.gui.window(h)?.outer
            };
            rect.write(&mut m.memory, a[1])?;
            1
        }
        "GetClientRect" => {
            let r = ui.controls[idx.ok_or("unknown child")?].window_rect();
            Rect::xywh(0, 0, r.w(), r.h()).write(&mut m.memory, a[1])?;
            1
        }
        "GetDlgItem" => ui
            .controls
            .iter()
            .find(|c| c.id == a[1] && c.handle != 0 && (h == 0 || c.parent == h || c.parent == 0))
            .map_or(0, |c| c.handle),
        "SetFocus" | "GetFocus" => {
            let prev = ui.focus.map_or(0, |i| ui.controls[i].handle);
            if name == "SetFocus" {
                ui.focus_on(
                    idx.filter(|&i| ui.controls[i].interactive()),
                    m.clock_us / 1000,
                );
            }
            prev
        }
        "ShowWindow" | "EnableWindow" | "DestroyWindow" => {
            let i = idx.ok_or("unknown child")?;
            if name == "DestroyWindow" {
                ui.discard_child(i, &mut m.gui);
                return Ok(1);
            }
            let c = &mut ui.controls[i];
            let prev = if name == "EnableWindow" {
                let was = c.disabled();
                if a[1] == 0 {
                    c.style |= 0x8000000
                } else {
                    c.style &= !0x8000000
                }
                was
            } else {
                let was = c.visible();
                if a[1] == 0 {
                    c.style &= !0x10000000
                } else {
                    c.style |= 0x10000000
                }
                was
            };
            if name == "ShowWindow" && !prev && c.visible() && c.class_atom.is_some() {
                c.invalid = Some(Rect::xywh(0, 0, c.rect.w(), c.rect.h()));
                m.gui.remove_paint(h);
                m.gui
                    .post([h, crate::gui::WM_PAINT, 0, 0], (m.clock_us / 1000) as u32);
            }
            if !c.interactive() && ui.focus == Some(i) {
                ui.focus = None;
            }
            ui.dirty = true;
            prev as u32
        }
        "SetWindowTextA" | "SetWindowTextW" => {
            let text = if a[1] == 0 {
                String::new()
            } else {
                m.memory.string(a[1], wide)?
            };
            if let Some(i) = idx {
                ui.controls[i].text = text;
                ui.controls[i].select(0, 0);
            } else {
                m.gui.window_mut(h)?.title = text;
            }
            ui.dirty = true;
            1
        }
        "GetWindowTextA" | "GetWindowTextW" => {
            let text = if let Some(i) = idx {
                ui.controls[i].text.clone()
            } else {
                m.gui.window(h)?.title.clone()
            };
            write_text(m, &text, a[1], a[2], wide)?
        }
        "SendMessageA" | "SendMessageW" => {
            if h == 0 {
                let _ = crate::win::fail(m, 1400, 0);
                return Ok(0);
            }
            let i = idx.ok_or("SendMessage requires a system control")?;
            let wide_msg = name.ends_with('W');
            let msg_str = if matches!(
                a[1],
                0x180 | 0x181 | 0x18f | 0x1a2 | 0x143 | 0x14a | 0x14c | 0x14d | 0x158
            ) && a[3] != 0
            {
                Some(m.memory.string(a[3], wide_msg)?)
            } else {
                None
            };
            let ui = &mut m.classic;
            let c = &mut ui.controls[i];
            ui.dirty = true;
            match a[1] {
                crate::gui::WM_MOUSEMOVE
                | crate::gui::WM_LBUTTONDOWN
                | crate::gui::WM_LBUTTONUP => {
                    m.control_pointer(i, a[1], a[3]);
                    0
                }
                crate::gui::WM_TIMER => 0,
                crate::gui::WM_PAINT => {
                    c.invalid = None;
                    m.gui.remove_paint(h);
                    0
                }
                // Button messages
                0xf0 => c.checked as u32,
                0xf1 => {
                    c.checked = a[2] != 0;
                    0
                }
                0xf5 => {
                    m.click_control(i);
                    0
                }
                // Edit messages
                0xb0 => {
                    let lo = c.caret.min(c.anchor) as u32;
                    let hi = c.caret.max(c.anchor) as u32;
                    if a[2] != 0 {
                        m.memory.write_u32(a[2], lo)?;
                    }
                    if a[3] != 0 {
                        m.memory.write_u32(a[3], hi)?;
                    }
                    lo | (hi << 16)
                }
                0xb1 => {
                    if a[2] == u32::MAX {
                        c.anchor = c.caret;
                    } else {
                        c.select(a[2] as usize, a[3] as usize);
                    }
                    0
                }
                0xb7 | 0xb8 | 0xb9 | 0xc5 | 0xc8 | 0xcf | 0xd0 | 0xd2 | 0xd3 | 0xd4 => 1, // common EM_* (SCROLLCARET, SETMODIFY, LIMITTEXT, FMTLINES, SETREADONLY, SETWORDBREAKPROC, SETMARGINS)
                0xbb | 0xba | 0xbc | 0xbd | 0xbe | 0xc1 | 0xc6 | 0xd6 => 0, // GETMODIFY, GETLINECOUNT, LINEINDEX, GETHANDLE, CANUNDO, SETHANDLE
                0xc2 => {
                    // EM_REPLACESEL
                    let s = if a[3] == 0 {
                        String::new()
                    } else {
                        m.memory.string(a[3], wide_msg)?
                    };
                    m.classic.controls[i].replace(&s);
                    0
                }
                // LB_GETITEMHEIGHT / LB_SETITEMHEIGHT. Fixed-height lists
                // report a usable height even before the first item is added.
                0x1a1 | 0x1a0 if c.kind == Kind::ListBox => {
                    let index = a[2] as usize;
                    if c.variable_rows() && index >= c.items.len() {
                        return Ok(u32::MAX);
                    }
                    if a[1] == 0x1a1 {
                        return Ok(c.row_height(index) as u32);
                    }
                    if !(1..=255).contains(&a[3]) {
                        return Ok(u32::MAX);
                    }
                    if c.variable_rows() {
                        c.row_heights.resize(c.items.len(), 0);
                        c.row_heights[index] = a[3] as u8;
                    } else {
                        c.item_height = a[3] as i32;
                    }
                    c.set_top_index(c.top_index);
                    0
                }
                0x18e if c.kind == Kind::ListBox => c.top_index as u32, // LB_GETTOPINDEX
                0x197 if c.kind == Kind::ListBox => {
                    // LB_SETTOPINDEX
                    c.set_top_index(a[2] as usize);
                    0
                }
                0x198 if c.kind == Kind::ListBox => {
                    // LB_GETITEMRECT
                    let index = a[2] as usize;
                    if index >= c.items.len() {
                        return Ok(u32::MAX);
                    }
                    let y = c.row_offset(index);
                    Rect::xywh(0, y, c.rect.w(), c.row_height(index)).write(&mut m.memory, a[3])?;
                    0
                }
                // ListBox messages
                0x180 | 0x143 => {
                    let s = msg_str.unwrap_or_default();
                    let pos = c.items.len() as u32;
                    if !c.row_heights.is_empty() {
                        c.row_heights.push(0);
                    }
                    c.items.push(s);
                    pos
                }
                0x181 | 0x14a => {
                    let s = msg_str.unwrap_or_default();
                    let idx_ins = if a[2] == u32::MAX {
                        c.items.len()
                    } else {
                        (a[2] as usize).min(c.items.len())
                    };
                    if !c.row_heights.is_empty() {
                        c.row_heights.insert(idx_ins, 0);
                    }
                    c.items.insert(idx_ins, s);
                    idx_ins as u32
                }
                0x182 | 0x144 => {
                    let k = a[2] as usize;
                    if k < c.items.len() {
                        c.items.remove(k);
                        if !c.row_heights.is_empty() {
                            c.row_heights.remove(k);
                        }
                        c.set_top_index(c.top_index);
                        if c.selected == k as i32 {
                            c.selected = -1;
                        } else if c.selected > k as i32 {
                            c.selected -= 1;
                        }
                        c.items.len() as u32
                    } else {
                        u32::MAX
                    }
                }
                0x184 | 0x14b => {
                    c.items.clear();
                    c.row_heights.clear();
                    c.top_index = 0;
                    c.selected = -1;
                    0
                }
                0x186 | 0x14e => {
                    let sel = a[2] as i32;
                    if sel >= 0 && (sel as usize) < c.items.len() {
                        c.selected = sel;
                        if c.kind == Kind::ComboBox {
                            c.text = c.items[sel as usize].clone();
                        }
                        sel as u32
                    } else {
                        c.selected = -1;
                        u32::MAX
                    }
                }
                0x188 | 0x147 => c.selected as u32,
                0x189 | 0x148 => {
                    let Some(s) = c.items.get(a[2] as usize).cloned() else {
                        return Ok(u32::MAX);
                    };
                    write_text(m, &s, a[3], 4096, wide_msg)?
                }
                0x18a | 0x149 => c.items.get(a[2] as usize).map_or(u32::MAX, |s| {
                    if wide_msg {
                        s.encode_utf16().count() as u32
                    } else {
                        s.len() as u32
                    }
                }),
                0x18b | 0x146 => c.items.len() as u32,
                0x18f | 0x1a2 | 0x14c | 0x14d | 0x158 => {
                    let needle = msg_str.unwrap_or_default().to_ascii_lowercase();
                    let start = if a[2] == u32::MAX || a[2] as usize >= c.items.len() {
                        0
                    } else {
                        a[2] as usize + 1
                    };
                    let exact = matches!(a[1], 0x1a2 | 0x158);
                    let hit = (start..c.items.len()).chain(0..start).find(|&k| {
                        let cand = c.items[k].to_ascii_lowercase();
                        if exact {
                            cand == needle
                        } else {
                            cand.starts_with(&needle)
                        }
                    });
                    if a[1] == 0x14d {
                        if let Some(k) = hit {
                            c.selected = k as i32;
                        }
                    }
                    hit.map_or(u32::MAX, |k| k as u32)
                }
                0x14f if c.kind == Kind::ComboBox => {
                    let show = a[2] != 0;
                    if c.dropped != show {
                        c.dropped = show;
                        m.notify_control(i, if show { 7 } else { 8 }); // CBN_DROPDOWN / CBN_CLOSEUP
                    }
                    1
                }
                0x152 if c.kind == Kind::ComboBox => {
                    // CB_GETDROPPEDCONTROLRECT
                    let (ox, oy) = super::user32::client_origin_for(m, h)?;
                    let r = m.classic.controls[i].rect;
                    Rect::xywh(ox, oy, r.w(), r.h()).write(&mut m.memory, a[3])?;
                    1
                }
                0x153 | 0x154 if c.kind == Kind::ComboBox => {
                    let height = match a[2] {
                        u32::MAX => &mut c.selection_height,
                        0 => &mut c.item_height,
                        _ => return Ok(u32::MAX),
                    };
                    if a[1] == 0x154 {
                        return Ok(*height as u32);
                    }
                    if !(1..=255).contains(&a[3]) {
                        return Ok(u32::MAX);
                    }
                    *height = a[3] as i32;
                    0
                }
                0x157 if c.kind == Kind::ComboBox => c.dropped as u32,
                0x151 | 0x19a => {
                    // CB_SETITEMDATA / LB_SETITEMDATA
                    m.win.item_data.insert((h, a[2] as usize), a[3]);
                    0
                }
                0x150 | 0x199 => {
                    // CB_GETITEMDATA / LB_GETITEMDATA
                    m.win
                        .item_data
                        .get(&(h, a[2] as usize))
                        .copied()
                        .unwrap_or(0)
                }
                // ProgressBar (msctls_progress32) & TrackBar (msctls_trackbar32)
                0x400 if c.kind == Kind::TrackBar => c.pos as u32,
                0x401 if c.kind == Kind::TrackBar => c.min as u32,
                0x402 if c.kind == Kind::TrackBar => c.max as u32,
                0x401 if c.kind == Kind::Progress => {
                    let prev = ((c.min as u32) & 0xffff) | (((c.max as u32) & 0xffff) << 16);
                    c.min = (a[3] & 0xffff) as i32;
                    c.max = ((a[3] >> 16) & 0xffff) as i32;
                    c.set_position(c.pos);
                    prev
                }
                0x402 if c.kind == Kind::Progress => {
                    let prev = c.pos;
                    c.set_position(a[2] as i32);
                    prev as u32
                }
                0x403 if c.kind == Kind::Progress => {
                    let prev = c.pos;
                    c.set_position(c.pos.saturating_add(a[2] as i32));
                    prev as u32
                }
                0x404 if c.kind == Kind::Progress => {
                    let prev = c.step;
                    c.step = a[2] as i32;
                    prev as u32
                }
                0x405 if c.kind == Kind::Progress => {
                    let prev = c.pos;
                    c.set_position(c.pos.saturating_add(c.step));
                    prev as u32
                }
                0x405 if c.kind == Kind::TrackBar => {
                    c.set_position(a[3] as i32);
                    0
                }
                0x406 if c.kind == Kind::Progress => {
                    c.min = a[2] as i32;
                    c.max = a[3] as i32;
                    c.set_position(c.pos);
                    0
                }
                0x406 if c.kind == Kind::TrackBar => {
                    c.min = (a[3] & 0xffff) as i16 as i32;
                    c.max = ((a[3] >> 16) & 0xffff) as i16 as i32;
                    c.set_position(c.pos);
                    0
                }
                0x407 if c.kind == Kind::TrackBar => {
                    c.min = a[3] as i32;
                    c.set_position(c.pos);
                    0
                }
                0x408 if c.kind == Kind::Progress => c.pos as u32,
                0x408 if c.kind == Kind::TrackBar => {
                    c.max = a[3] as i32;
                    c.set_position(c.pos);
                    0
                }
                // Common Controls: TreeView (0x1100+), ListView (0x1000+), StatusBar / ToolBar (0x0400+)
                0x1100 | 0x1132 if c.kind == Kind::TreeView => {
                    // TVM_INSERTITEMA / TVM_INSERTITEMW
                    let text_ptr = m.memory.read_u32(a[3] + 24)?;
                    let label = if text_ptr != 0 && text_ptr != u32::MAX {
                        m.memory
                            .string(text_ptr, a[1] == 0x1132)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    c.items.push(label);
                    c.items.len() as u32 // HTREEITEM = 1-based index
                }
                0x1101 if c.kind == Kind::TreeView => {
                    // TVM_DELETEITEM
                    if a[3] == 0 || a[3] == 0xffff_0000 {
                        c.items.clear();
                        c.selected = -1;
                    } else if let Some(pos) = (a[3] as usize).checked_sub(1) {
                        if pos < c.items.len() {
                            c.items.remove(pos);
                        }
                    }
                    1
                }
                0x1102 if c.kind == Kind::TreeView => 1, // TVM_EXPAND
                0x1105 if c.kind == Kind::TreeView => c.items.len() as u32, // TVM_GETCOUNT
                0x1109 if c.kind == Kind::TreeView => 0, // TVM_SETIMAGELIST
                0x110a if c.kind == Kind::TreeView => {
                    // TVM_GETNEXTITEM
                    if a[2] == 0 && !c.items.is_empty() {
                        1
                    } else if a[2] == 9 && c.selected >= 0 {
                        c.selected as u32 + 1
                    } else {
                        0
                    }
                }
                0x110b if c.kind == Kind::TreeView => {
                    // TVM_SELECTITEM
                    c.selected = if a[3] == 0 {
                        -1
                    } else {
                        (a[3] as i32 - 1).min(c.items.len() as i32 - 1)
                    };
                    1
                }
                0x110c | 0x113e if c.kind == Kind::TreeView => {
                    // TVM_GETITEMA / W
                    let hitem = m.memory.read_u32(a[3] + 4)?;
                    let mask = m.memory.read_u32(a[3])?;
                    if mask & 1 != 0 {
                        let ptr = m.memory.read_u32(a[3] + 16)?;
                        let cap = m.memory.read_u32(a[3] + 20)?;
                        if ptr != 0 && cap != 0 {
                            let s = hitem
                                .checked_sub(1)
                                .and_then(|i| c.items.get(i as usize))
                                .cloned()
                                .unwrap_or_default();
                            let _ = write_text(m, &s, ptr, cap, a[1] == 0x113e)?;
                        }
                    }
                    1
                }
                0x110d | 0x113f if c.kind == Kind::TreeView => 1, // TVM_SETITEMA / W
                0x1003 if c.kind == Kind::ListView => 0,          // LVM_SETIMAGELIST
                0x1004 if c.kind == Kind::ListView => c.items.len() as u32, // LVM_GETITEMCOUNT
                0x1007 | 0x104d if c.kind == Kind::ListView => {
                    // LVM_INSERTITEMA / W
                    let text_ptr = m.memory.read_u32(a[3] + 20)?;
                    let label = if text_ptr != 0 && text_ptr != u32::MAX {
                        m.memory
                            .string(text_ptr, a[1] == 0x104d)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    c.items.push(label);
                    (c.items.len() - 1) as u32
                }
                0x1008 if c.kind == Kind::ListView => {
                    if (a[2] as usize) < c.items.len() {
                        c.items.remove(a[2] as usize);
                        1
                    } else {
                        0
                    }
                }
                0x1009 if c.kind == Kind::ListView => {
                    c.items.clear();
                    c.selected = -1;
                    1
                }
                0x100c if c.kind == Kind::ListView => {
                    if c.selected >= 0 {
                        c.selected as u32
                    } else {
                        u32::MAX
                    }
                }
                0x101b | 0x1061 if c.kind == Kind::ListView => a[2], // LVM_INSERTCOLUMNA / W
                0x101e if c.kind == Kind::ListView => 1,             // LVM_SETCOLUMNWIDTH
                0x1036 if c.kind == Kind::ListView => {
                    let prev = c.pos as u32;
                    let next = if a[2] == 0 {
                        a[3]
                    } else {
                        (prev & !a[2]) | (a[3] & a[2])
                    };
                    c.pos = next as i32;
                    prev
                }
                0x1037 if c.kind == Kind::ListView => c.pos as u32,
                0x1001 | 0x1024 | 0x1026 | 0x111d | 0x111e
                    if matches!(c.kind, Kind::ListView | Kind::TreeView) =>
                {
                    1
                }
                0x0401 | 0x040b if c.kind == Kind::StatusBar => {
                    c.text = if a[3] != 0 {
                        m.memory.string(a[3], a[1] == 0x040b).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    1
                }
                0x0404 | 0x0406 | 0x0409 if c.kind == Kind::StatusBar => 1,
                0x0401 | 0x0402 | 0x041e | 0x0421 | 0x0430 if c.kind == Kind::ToolBar => 1,
                0x0414 | 0x0444 if c.kind == Kind::ToolBar => {
                    let n = a[2].min(32);
                    for _ in 0..n {
                        c.items.push(format!("B{}", c.items.len() + 1));
                    }
                    1
                }
                0x0418 if c.kind == Kind::ToolBar => c.items.len() as u32,
                0x041c | 0x044d if c.kind == Kind::ToolBar => 0,
                // WM_SETREDRAW / WM_SIZE / WM_SETFONT / WM_GETFONT
                0x000b => {
                    m.classic.dirty = true;
                    return Ok(0);
                }
                0x0005 => {
                    let w = (a[3] & 0xffff) as i32;
                    let h = ((a[3] >> 16) & 0xffff) as i32;
                    if w > 0 && h > 0 {
                        c.rect = Rect::xywh(c.rect.left, c.rect.top, w.min(4096), h.min(4096));
                        ui.dirty = true;
                    }
                    0
                }
                0x0030 => 0,
                0x0031 => 0,
                // WM_GETTEXT / WM_SETTEXT forwarded via SendMessage
                0x000c => {
                    c.text = if a[3] == 0 {
                        String::new()
                    } else {
                        m.memory.string(a[3], wide_msg)?
                    };
                    1
                }
                0x000d => {
                    let s = c.text.clone();
                    write_text(m, &s, a[3], a[2], wide_msg)?
                }
                0x000e => c.text.chars().count() as u32,
                0x0400.. => 0,
                _ => return Err(format!("unsupported control message {:#x}", a[1])),
            }
        }
        "GetScrollPos" | "SetScrollPos" | "SetScrollRange" => {
            let c = &mut ui.controls[idx.ok_or("expected a scrollbar")?];
            if c.kind != Kind::Scroll || a[1] != 2 {
                return Err("only SB_CTL is supported".into());
            }
            let prev = c.pos;
            if name == "SetScrollRange" {
                let (lo, hi) = (a[2] as i32, a[3] as i32);
                if lo >= hi || lo < -32768 || hi > 65535 {
                    return Ok(0);
                }
                c.min = lo;
                c.max = hi;
                c.pos = c.pos.clamp(lo, hi);
            } else if name == "SetScrollPos" {
                c.pos = (a[2] as i32).clamp(c.min, c.max);
            }
            ui.dirty = true;
            if name == "SetScrollRange" {
                1
            } else {
                prev as u32
            }
        }
        _ => return Err(format!("unimplemented API user32.dll!{name}")),
    };
    Ok(val)
}
