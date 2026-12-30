use super::{secondary_rects, Classic, Hit, Kind};
use crate::{
    gdi::{Bitmap, Rect},
    gui::*,
    Machine, Result,
};

const WM_COMMAND: u32 = 0x111;

impl Classic {
    /// WS_GROUP marks the start of a group in child creation order.
    fn group_range(&self, index: usize) -> std::ops::Range<usize> {
        let start = (0..=index)
            .rev()
            .find(|&i| self.controls[i].style & 0x20000 != 0)
            .unwrap_or(0);
        let end = (index + 1..self.controls.len())
            .find(|&i| self.controls[i].style & 0x20000 != 0)
            .unwrap_or(self.controls.len());
        start..end
    }

    pub fn focus_on(&mut self, idx: Option<usize>, now: u64) {
        self.focus = idx;
        self.blink = true;
        self.blink_at = now + 500;
        self.dirty = true;
    }

    pub fn caret_active(&self) -> bool {
        !self.inactive
            && !self.minimized
            && self.dialog.is_none()
            && self
                .focus
                .and_then(|i| self.controls.get(i))
                .is_some_and(|c| c.kind == Kind::Edit && c.caret == c.anchor)
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        if let Some(d) = &self.dialog {
            return d.hit(x, y);
        }
        for (id, r) in self.buttons() {
            if r.contains(x, y) {
                return Hit::Caption(id);
            }
        }
        if self.title_bar().contains(x, y) {
            return Hit::Title;
        }
        if self.minimized {
            return Hit::None;
        }
        for (i, (r, _)) in self.menu_items().iter().enumerate() {
            if r.contains(x, y) {
                return Hit::Menu(i);
            }
        }
        for (i, (r, _)) in self.popup_items().iter().enumerate() {
            if r.contains(x, y) {
                return Hit::Item(i);
            }
        }
        let client = self.client();
        if !client.contains(x, y) {
            return Hit::None;
        }
        let (x, y) = (x - client.left, y - client.top);
        // Check dropped ComboBox popups first so items outside box bounds remain clickable.
        for (i, c) in self.children().rev() {
            if c.visible() && c.kind == Kind::ComboBox && c.dropped && !c.items.is_empty() {
                let row_h = c.window_rect().h();
                let drop_h = c.drop_height();
                let list = Rect::xywh(c.rect.left, c.rect.top + row_h, c.rect.w(), drop_h);
                if list.contains(x, y) {
                    return Hit::Child(i, 6);
                }
            }
        }
        for (i, c) in self.children().rev() {
            if c.visible() && !c.group() && !c.mouse_transparent() && c.window_rect().contains(x, y)
            {
                if !c.interactive() {
                    return Hit::None;
                }
                let part = if c.kind == Kind::Scroll {
                    c.scroll_part(if c.vertical() {
                        y - c.rect.top
                    } else {
                        x - c.rect.left
                    })
                } else {
                    0
                };
                return Hit::Child(i, part);
            }
        }
        Hit::Client
    }
    pub(crate) fn discard_child(&mut self, i: usize, gui: &mut Gui) {
        let c = &mut self.controls[i];
        if c.handle == 0 {
            return;
        }
        gui.discard_target(c.handle);
        self.child_order.retain(|&j| j != i);
        c.handle = 0;
        c.style &= !0x1000_0000;
        if self.focus == Some(i) {
            self.focus = None;
        }
        if matches!(self.down, Hit::Child(index, _) if index == i) {
            self.down = Hit::None;
        }
        if matches!(self.over, Hit::Child(index, _) if index == i) {
            self.over = Hit::None;
        }
        self.dirty = true;
    }

    pub fn reset_capture(&mut self) {
        self.down = Hit::None;
        self.over = Hit::None;
        self.popup = None;
        self.secondary_popup = None;
        self.dirty = true;
    }
}

impl Machine {
    pub fn set_window_active(&mut self, active: bool) {
        self.classic.inactive = !active;
        self.classic.dirty = true;
        if !active {
            self.classic.ctrl = false;
            self.classic.shift = false;
            self.gui.capture = 0;
            self.gui.last_press = None;
            self.win.keys[0] &= !0x76; // VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1/2
            self.classic.reset_capture();
        }
    }
    pub fn caret_active(&self) -> bool {
        self.classic.caret_active()
    }

    pub fn dialog_open(&self) -> bool {
        self.classic.dialog.is_some()
    }
    pub(crate) fn notify_control(&mut self, idx: usize, code: u32) {
        let c = &self.classic.controls[idx];
        let (wp, lp) = ((c.id & 65535) | (code << 16), c.handle);
        let target = if c.parent != 0 {
            c.parent
        } else if let Some(w) = &self.gui.window {
            w.hwnd
        } else {
            return;
        };
        self.gui
            .post([target, WM_COMMAND, wp, lp], (self.clock_us / 1000) as u32);
    }
    pub(crate) fn click_control(&mut self, idx: usize) {
        let c = &self.classic.controls[idx];
        if !c.interactive() || c.kind != Kind::Button {
            return;
        }
        match c.style & 15 {
            3 => self.classic.controls[idx].checked = !c.checked,
            9 => {
                for i in self.classic.group_range(idx) {
                    let c = &mut self.classic.controls[i];
                    if c.kind == Kind::Button && matches!(c.style & 15, 4 | 9) {
                        c.checked = i == idx;
                    }
                }
            }
            _ => {}
        }
        self.classic.dirty = true;
        self.notify_control(idx, 0);
    }
    fn scroll_control(&mut self, idx: usize, part: u8, offset: i32) {
        let c = &mut self.classic.controls[idx];
        let (b, _, travel) = c.scroll_geometry();
        let pos = match part {
            0 => c.pos - 1,
            1 => c.pos + 1,
            2 => c.pos - 10,
            3 => c.pos + 10,
            _ => {
                c.min
                    + (((offset - b - b / 2).clamp(0, travel) as i64 * (c.max - c.min) as i64)
                        / travel.max(1) as i64) as i32
            }
        };
        c.pos = pos.clamp(c.min, c.max);
        let target = if c.parent != 0 {
            c.parent
        } else if let Some(w) = &self.gui.window {
            w.hwnd
        } else {
            return;
        };
        let msg = if c.vertical() { 0x115 } else { 0x114 };
        let handle = c.handle;
        self.classic.dirty = true;
        self.gui.post(
            [target, msg, part as u32 | ((c.pos as u32) << 16), handle],
            (self.clock_us / 1000) as u32,
        );
    }
    fn caption_action(&mut self, id: u8) -> Result<()> {
        if id == 2 {
            self.post_input(WM_CLOSE, 0, 0);
            return Ok(());
        }
        let ui = &mut self.classic;
        if id == 0 {
            ui.minimized = !ui.minimized;
        } else {
            ui.maximized = !ui.maximized;
            ui.minimized = false;
        }
        self.apply_caption_rect()
    }

    pub(super) fn apply_caption_rect(&mut self) -> Result<()> {
        let ui = &mut self.classic;
        let Some(screen) = &ui.screen else {
            return Ok(());
        };
        let bounds = screen.layout.bounds();
        ui.outer = if ui.minimized {
            Rect::xywh(2, bounds.bottom - 29, ui.normal.w().min(192), 27)
        } else if ui.maximized {
            bounds
        } else {
            ui.normal
        };
        if !ui.minimized {
            let r = ui.client();
            if let Some(w) = self.gui.window.as_mut() {
                let hwnd = w.hwnd;
                w.outer = ui.outer;
                if w.bounds.w() != r.w() || w.bounds.h() != r.h() {
                    let mut bitmap = Bitmap::host(r.w(), r.h())?;
                    if let Some((old_width, old_height, data)) = self.graphics.framebuffer() {
                        bitmap.painter(&mut self.memory, None)?.client_rgba(
                            Rect::xywh(0, 0, old_width as i32, old_height as i32),
                            old_width as usize,
                            data,
                        );
                    }
                    self.graphics.front = Some(bitmap);
                    w.bounds = Rect::xywh(0, 0, r.w(), r.h());
                    self.gui.post(
                        [
                            hwnd,
                            5,
                            if ui.maximized { 2 } else { 0 },
                            r.w() as u32 | ((r.h() as u32) << 16),
                        ],
                        (self.clock_us / 1000) as u32,
                    );
                }
                self.gui
                    .invalidate(hwnd, None, true, (self.clock_us / 1000) as u32);
            }
        }
        ui.dirty = true;
        Ok(())
    }
    fn answer(&mut self, id: u32) {
        self.classic.reply = Some(id);
        self.classic.reset_capture();
    }

    fn secondary_at(&self, x: i32, y: i32) -> Option<u32> {
        self.gui.z_order.iter().rev().copied().find(|h| {
            self.gui
                .secondary
                .get(h)
                .is_some_and(|w| w.visible && !w.destroying && w.outer.contains(x, y))
        })
    }
    fn handle_secondary_pointer(&mut self, id: u32, wp: u32, x: i32, y: i32) -> Result<bool> {
        let down = self.classic.down;
        if let Hit::SecondaryTitle(hwnd) = down {
            if id == WM_MOUSEMOVE {
                if let (Some(s), Some(w)) = (
                    self.classic.screen.as_ref(),
                    self.gui.secondary.get_mut(&hwnd),
                ) {
                    let (ww, wh) = (w.outer.w(), w.outer.h());
                    w.outer = Rect::xywh(
                        (x - self.classic.drag.0).clamp(0, (s.layout.width - ww).max(0)),
                        (y - self.classic.drag.1).clamp(0, (s.layout.height - wh).max(0)),
                        ww,
                        wh,
                    );
                    self.classic.dirty = true;
                }
            } else if id == WM_LBUTTONUP {
                self.classic.down = Hit::None;
                self.classic.dirty = true;
            }
            return Ok(true);
        }
        if let Hit::SecondaryClose(hwnd) = down {
            if id == WM_LBUTTONUP {
                self.classic.down = Hit::None;
                self.classic.dirty = true;
                let inside = self
                    .gui
                    .secondary
                    .get(&hwnd)
                    .and_then(|w| secondary_rects(w).1)
                    .is_some_and(|r| r.contains(x, y));
                if inside {
                    self.gui
                        .post([hwnd, WM_CLOSE, 0, 0], (self.clock_us / 1000) as u32);
                }
            }
            return Ok(true);
        }
        if let Hit::Child(i, part) = down {
            if let Some(parent) = self
                .classic
                .controls
                .get(i)
                .map(|c| c.parent)
                .filter(|&p| self.gui.secondary.contains_key(&p))
            {
                let area = secondary_rects(&self.gui.secondary[&parent]).2;
                if id == WM_MOUSEMOVE {
                    let c = &mut self.classic.controls[i];
                    if c.kind == Kind::Edit {
                        c.caret = c.char_at(x - area.left - c.rect.left);
                        self.classic.dirty = true;
                    } else if c.kind == Kind::Scroll && part == 5 {
                        let offset = if c.vertical() {
                            y - area.top - c.rect.top
                        } else {
                            x - area.left - c.rect.left
                        };
                        self.scroll_control(i, 5, offset);
                    }
                    return Ok(true);
                }
                if id == WM_LBUTTONUP {
                    self.classic.down = Hit::None;
                    self.classic.dirty = true;
                    let c = &self.classic.controls[i];
                    if c.window_rect().contains(x - area.left, y - area.top) {
                        self.click_control(i);
                    }
                    return Ok(true);
                }
            }
        }
        // Handle open secondary window menu dropdown before ordinary hit testing.
        if let Some((ph, menu_idx)) = self.classic.secondary_popup {
            let popup_state = self.gui.secondary.get(&ph).map(|w| {
                let items = self.classic.secondary_popup_items(w, menu_idx);
                let pop_hit = items
                    .iter()
                    .enumerate()
                    .find(|(_, (r, _))| r.contains(x, y))
                    .map(|(i, (_, item))| (i, item.command, item.flags & 0x803 != 0));
                let bar_hit = self
                    .classic
                    .secondary_menu_items(w)
                    .iter()
                    .enumerate()
                    .find(|(_, (r, _))| r.contains(x, y))
                    .map(|(i, _)| i);
                (pop_hit, bar_hit)
            });
            if let Some((pop_hit, bar_hit)) = popup_state {
                if id == WM_MOUSEMOVE {
                    if let Some(i) = bar_hit {
                        self.classic.secondary_popup = Some((ph, i));
                        self.classic.over = Hit::SecondaryMenu(ph, i);
                        self.classic.dirty = true;
                    } else if let Some((ri, _, _)) = pop_hit {
                        self.classic.over = Hit::SecondaryItem(ph, ri);
                        self.classic.dirty = true;
                    }
                    return Ok(true);
                }
                if id == WM_LBUTTONDOWN {
                    if let Some((_, cmd, disabled)) = pop_hit {
                        self.classic.secondary_popup = None;
                        self.classic.down = Hit::None;
                        self.classic.dirty = true;
                        if !disabled {
                            self.gui
                                .post([ph, WM_COMMAND, cmd, 0], (self.clock_us / 1000) as u32);
                        }
                        return Ok(true);
                    }
                    if let Some(i) = bar_hit {
                        self.classic.secondary_popup =
                            if i == menu_idx { None } else { Some((ph, i)) };
                        self.classic.down = Hit::None;
                        self.classic.dirty = true;
                        return Ok(true);
                    }
                    self.classic.secondary_popup = None;
                    self.classic.down = Hit::None;
                    self.classic.dirty = true;
                    return Ok(true);
                }
                if id == WM_LBUTTONUP {
                    return Ok(true);
                }
            } else {
                self.classic.secondary_popup = None;
            }
        }
        let Some(hwnd) = self.secondary_at(x, y) else {
            return Ok(false);
        };
        let w_ref = &self.gui.secondary[&hwnd];
        let (title_bar, close_btn, area) = secondary_rects(w_ref);
        let menu_hit = self
            .classic
            .secondary_menu_items(w_ref)
            .iter()
            .enumerate()
            .find(|(_, (r, _))| r.contains(x, y))
            .map(|(i, (_, item))| (i, item.flags, item.command));
        let (lx, ly) = (x - area.left, y - area.top);
        let close_hit = close_btn.is_some_and(|r| r.contains(x, y));
        let title_hit = title_bar.contains(x, y);
        if close_hit {
            self.classic.over = Hit::SecondaryClose(hwnd);
        } else if let Some((mi, _, _)) = menu_hit {
            self.classic.over = Hit::SecondaryMenu(hwnd, mi);
            self.classic.dirty = true;
        }
        if id == WM_LBUTTONDOWN {
            self.classic.inactive = false;
            self.classic.dirty = true;
            self.gui.bring_to_front(hwnd);
            if close_hit {
                self.classic.down = Hit::SecondaryClose(hwnd);
                return Ok(true);
            }
            if let Some((mi, flags, cmd)) = menu_hit {
                if flags & 0x10 != 0 {
                    self.classic.secondary_popup = Some((hwnd, mi));
                } else if flags & 3 == 0 {
                    self.gui
                        .post([hwnd, WM_COMMAND, cmd, 0], (self.clock_us / 1000) as u32);
                }
                return Ok(true);
            }
            if title_hit {
                let outer = self.gui.secondary[&hwnd].outer;
                self.classic.down = Hit::SecondaryTitle(hwnd);
                self.classic.drag = (x - outer.left, y - outer.top);
                return Ok(true);
            }
        }
        if area.contains(x, y) {
            let mut hit_child = None;
            for (i, c) in self.classic.children().rev() {
                if c.visible()
                    && c.parent == hwnd
                    && c.kind == Kind::ComboBox
                    && c.dropped
                    && !c.items.is_empty()
                {
                    let row_h = c.window_rect().h();
                    let drop_h = c.drop_height();
                    let list = Rect::xywh(c.rect.left, c.rect.top + row_h, c.rect.w(), drop_h);
                    if list.contains(lx, ly) {
                        hit_child = Some((i, 6));
                        break;
                    }
                }
            }
            if hit_child.is_none() {
                for (i, c) in self.classic.children().rev() {
                    if c.visible()
                        && c.parent == hwnd
                        && !c.group()
                        && !c.mouse_transparent()
                        && c.window_rect().contains(lx, ly)
                    {
                        if !c.interactive() {
                            return Ok(true);
                        }
                        let part = if c.kind == Kind::Scroll {
                            c.scroll_part(if c.vertical() {
                                ly - c.rect.top
                            } else {
                                lx - c.rect.left
                            })
                        } else {
                            0
                        };
                        hit_child = Some((i, part));
                        break;
                    }
                }
            }
            if let Some((i, part)) = hit_child {
                self.classic.over = Hit::Child(i, part);
                if matches!(id, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
                    self.classic.down = Hit::Child(i, part);
                    self.classic.focus_on(Some(i), self.clock_us / 1000);
                    let c = &mut self.classic.controls[i];
                    if c.kind == Kind::Edit {
                        let at = c.char_at(lx - c.rect.left);
                        c.select(at, at);
                    } else if c.kind == Kind::Scroll && part != 5 {
                        self.scroll_control(i, part, 0);
                    } else if c.kind == Kind::ListBox {
                        if let Some(item_idx) = c.row_at(ly - c.rect.top - 2) {
                            c.selected = item_idx as i32;
                            self.notify_control(i, 1);
                        }
                    } else if c.kind == Kind::ComboBox {
                        if part == 6 {
                            let row_h = c.window_rect().h();
                            let item_idx = (ly - (c.rect.top + row_h + 1)) / c.item_height;
                            if item_idx >= 0 && (item_idx as usize) < c.items.len() {
                                c.selected = item_idx;
                                c.text = c.items[item_idx as usize].clone();
                                c.dropped = false;
                                self.notify_control(i, 1);
                            }
                        } else {
                            c.dropped = !c.dropped;
                        }
                    } else if c.kind == Kind::TrackBar {
                        c.set_track_x(lx - c.rect.left);
                    }
                }
                return Ok(true);
            }
            if id == WM_LBUTTONDOWN {
                self.classic.focus_on(None, self.clock_us / 1000);
            }
            let lp = (lx as u16 as u32) | ((ly as u32) << 16);
            self.queue_input(hwnd, id, wp, lp);
        }
        Ok(true)
    }

    // Called when a guest subclass chains to the original window procedure.
    pub(crate) fn control_pointer(&mut self, i: usize, id: u32, lp: u32) {
        let c = &self.classic.controls[i];
        if c.kind == Kind::Static && c.visible() && !c.disabled() && c.style & 0x100 != 0 {
            match id {
                WM_LBUTTONDOWN => self.notify_control(i, 0), // STN_CLICKED
                WM_LBUTTONDBLCLK => self.notify_control(i, 1), // STN_DBLCLK
                _ => {}
            }
            return;
        }
        if !c.interactive() {
            return;
        }
        let id = if id == WM_LBUTTONDBLCLK {
            WM_LBUTTONDOWN
        } else {
            id
        };
        let (x, y) = (lp as i16 as i32, lp as i32 >> 16);
        let inside = (0..c.rect.w()).contains(&x) && (0..c.rect.h()).contains(&y);
        if c.kind == Kind::ListBox && inside && id == WM_LBUTTONDOWN {
            if let Some(row) = c.row_at(y) {
                self.classic.controls[i].selected = row as i32;
                self.classic.focus_on(Some(i), self.clock_us / 1000);
                self.notify_control(i, 1); // LBN_SELCHANGE
            }
            return;
        }
        if c.kind != Kind::Button {
            return;
        }
        let hit = Hit::Child(i, 0);
        self.classic.over = if inside { hit } else { Hit::None };
        if id == WM_LBUTTONDOWN {
            self.gui.capture = c.handle;
            self.classic.down = hit;
            self.classic.focus_on(Some(i), self.clock_us / 1000);
        } else if id == WM_LBUTTONUP && self.classic.down == hit {
            self.classic.down = Hit::None;
            if self.gui.capture == c.handle {
                self.gui.capture = 0;
                if inside {
                    self.click_control(i);
                }
            }
        }
    }

    // A subclassed control owns the mouse messages, even if it is drawn
    // by the application rather than our desktop compositor.
    fn guest_pointer_target(&self, x: i32, y: i32) -> Option<(u32, i32, i32)> {
        let capture = self.gui.capture;
        let parent = if capture != 0 {
            self.classic
                .child(capture)
                .map_or(capture, |i| self.classic.controls[i].parent)
        } else {
            self.secondary_at(x, y).or_else(|| {
                self.gui
                    .window
                    .as_ref()
                    .filter(|w| w.visible)
                    .map(|w| w.hwnd)
            })?
        };
        let (px, py) = if self.gui.is_primary(parent) {
            if self.direct_primary() {
                (x, y)
            } else {
                let area = self.classic.client();
                (x - area.left, y - area.top)
            }
        } else {
            let area = secondary_rects(self.gui.secondary.get(&parent)?).2;
            (x - area.left, y - area.top)
        };
        if capture == parent {
            return Some((parent, px, py));
        }
        let (_, child) = self.classic.children().rev().find(|(_, c)| {
            c.parent == parent
                && c.visible()
                && !c.disabled()
                && c.handle != 0
                && !c.group()
                && if capture != 0 {
                    c.handle == capture
                } else {
                    !c.mouse_transparent() && c.window_rect().contains(px, py)
                }
        })?;
        let subclassed = child.proc != 0 && !(0x7e00_0000..=0x7eff_ffff).contains(&child.proc);
        (subclassed || (child.kind == Kind::Static && child.style & 0x100 != 0)).then_some((
            child.handle,
            px - child.rect.left,
            py - child.rect.top,
        ))
    }

    /// Convert desktop hit testing to either a control operation or a client-coordinate message.
    pub fn post_pointer(&mut self, id: u32, wp: u32, x: i32, y: i32) -> Result<bool> {
        if !(WM_MOUSEMOVE..=WM_MOUSEHWHEEL).contains(&id) || self.window_title().is_none() {
            return Ok(false);
        }
        let (x, y) = (x.clamp(-65536, 65536), y.clamp(-65536, 65536));
        let direct = self.direct_primary();
        // The GPU canvas is the client backbuffer. Compute screen coordinates
        // before routing wheel messages and sampling the cursor for MSG.pt.
        let r = &self.dx.render;
        let gpu_target = self
            .gui
            .window
            .as_ref()
            .filter(|w| {
                w.visible
                    && !direct
                    && self.classic.dialog.is_none()
                    && r.enabled
                    && r.frames != 0
                    && r.width > 0
                    && r.height > 0
            })
            .map(|w| {
                if r.fullscreen {
                    (w.hwnd, x, y, [x as u32, y as u32])
                } else {
                    let cx = x * w.bounds.w() / r.width as i32;
                    let cy = y * w.bounds.h() / r.height as i32;
                    let area = self.classic.client();
                    (
                        w.hwnd,
                        cx,
                        cy,
                        [(cx + area.left) as u32, (cy + area.top) as u32],
                    )
                }
            });
        self.gui.point = gpu_target.map_or([x as u32, y as u32], |(_, _, _, point)| point);
        let mask = match id {
            WM_LBUTTONDOWN..=WM_LBUTTONDBLCLK => 1 << 1,
            WM_RBUTTONDOWN..=WM_RBUTTONDBLCLK => 1 << 2,
            WM_MBUTTONDOWN..=WM_MBUTTONDBLCLK => 1 << 4,
            WM_XBUTTONDOWN..=WM_XBUTTONDBLCLK => match wp >> 16 {
                1 => 1 << 5,
                2 => 1 << 6,
                _ => return Ok(false),
            },
            _ => 0,
        };
        if matches!(
            id,
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP
        ) {
            self.win.keys[0] &= !mask;
        } else {
            self.win.keys[0] |= mask;
        }
        if matches!(id, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
            if self.classic.dialog.is_some() {
                return Ok(true);
            }
            if id == WM_MOUSEWHEEL {
                self.mouse_delta([0, 0, wp as i32 >> 16]);
            }
            // Wheel lParam stays in screen coordinates, even for a child.
            let Some(top) = self.gui.top_visible() else {
                return Ok(false);
            };
            let target = self
                .classic
                .focus
                .and_then(|i| self.classic.controls.get(i))
                .filter(|c| c.parent == top.hwnd && c.visible() && !c.disabled() && c.proc != 0)
                .map_or(top.hwnd, |c| c.handle);
            let [sx, sy] = self.gui.point;
            return Ok(self.queue_input(target, id, wp, (sx & 0xffff) | (sy << 16)));
        }
        if let Some((hwnd, cx, cy, _)) = gpu_target {
            let lp = cx as u16 as u32 | ((cy as u32) << 16);
            return Ok(self.queue_input(hwnd, id, wp, lp));
        }
        if self.classic.dialog.is_none() {
            if let Some((hwnd, cx, cy)) = self.guest_pointer_target(x, y) {
                let lp = cx as u16 as u32 | ((cy as u32) << 16);
                return Ok(self.queue_input(hwnd, id, wp, lp));
            }
        }
        if direct {
            if self.handle_secondary_pointer(id, wp, x, y)? {
                return Ok(true);
            }
            if let Some(hwnd) = self
                .gui
                .window
                .as_ref()
                .filter(|w| w.visible)
                .map(|w| w.hwnd)
            {
                return Ok(self.post_input_to(hwnd, id, wp, x as u16 as u32 | ((y as u32) << 16)));
            }
            return Ok(false);
        }
        if self.classic.dialog.is_none() && self.handle_secondary_pointer(id, wp, x, y)? {
            return Ok(true);
        }
        let ui = &mut self.classic;
        let hit = ui.hit(x, y);
        let area = ui.client();
        if !matches!(id, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP) {
            if hit == Hit::Client && ui.popup.is_none() {
                if let Some(w) = self.gui.window.as_ref().filter(|w| w.visible) {
                    let lp = (x - area.left) as u16 as u32 | (((y - area.top) as u32) << 16);
                    return Ok(self.queue_input(w.hwnd, id, wp, lp));
                }
            }
            // A second press on host-drawn controls still acts as a press.
            if id != WM_LBUTTONDBLCLK {
                return Ok(true);
            }
        }
        let id = if id == WM_LBUTTONDBLCLK {
            WM_LBUTTONDOWN
        } else {
            id
        };
        if ui.over != hit {
            ui.dirty = true;
            ui.over = hit;
            if let Hit::Menu(i) = hit {
                if ui.popup.is_some() {
                    ui.popup = Some(i);
                }
            }
        }
        if id == WM_LBUTTONDOWN {
            ui.inactive = false;
            ui.dirty = true;
            if ui.popup.is_some() && !matches!(hit, Hit::Menu(_) | Hit::Item(_)) {
                ui.popup = None;
                ui.down = Hit::None;
                return Ok(true);
            }
            ui.down = hit;
            match hit {
                Hit::Title => ui.drag = (x - ui.outer.left, y - ui.outer.top),
                Hit::Menu(i) => {
                    let item = ui.menu_items()[i].1;
                    if item.flags & 0x10 != 0 {
                        ui.popup = if ui.popup == Some(i) { None } else { Some(i) };
                    }
                }
                Hit::Answer(i) => {
                    if let Some(d) = &mut ui.dialog {
                        d.focus = i;
                    }
                }
                Hit::Child(i, part) => {
                    ui.focus_on(Some(i), self.clock_us / 1000);
                    let c = &mut ui.controls[i];
                    if c.kind == Kind::Edit {
                        let at = c.char_at(x - area.left - c.rect.left);
                        c.select(at, at);
                    } else if c.kind == Kind::Scroll && part != 5 {
                        self.scroll_control(i, part, 0);
                        return Ok(true);
                    } else if c.kind == Kind::ListBox {
                        let rel_y = y - area.top - c.rect.top - 2;
                        if let Some(item_idx) = c.row_at(rel_y) {
                            c.selected = item_idx as i32;
                            self.notify_control(i, 1); // LBN_SELCHANGE
                        }
                        return Ok(true);
                    } else if c.kind == Kind::ComboBox {
                        if part == 6 {
                            let row_h = c.window_rect().h();
                            let rel_y = y - area.top - (c.rect.top + row_h + 1);
                            let item_idx = rel_y / c.item_height;
                            if item_idx >= 0 && (item_idx as usize) < c.items.len() {
                                c.selected = item_idx;
                                c.text = c.items[item_idx as usize].clone();
                                c.dropped = false;
                                self.notify_control(i, 1); // CBN_SELCHANGE
                            }
                        } else {
                            c.dropped = !c.dropped;
                        }
                        return Ok(true);
                    } else if c.kind == Kind::TrackBar {
                        c.set_track_x(x - area.left - c.rect.left);
                        return Ok(true);
                    }
                }
                Hit::Client => ui.focus_on(None, self.clock_us / 1000),
                _ => {}
            }
        } else if id == WM_MOUSEMOVE {
            match ui.down {
                Hit::Title if !ui.maximized && !ui.minimized => {
                    if let Some(s) = &ui.screen {
                        let (w, h) = (ui.outer.w(), ui.outer.h());
                        ui.outer = Rect::xywh(
                            (x - ui.drag.0).clamp(0, (s.layout.width - w).max(0)),
                            (y - ui.drag.1).clamp(0, (s.layout.height - h).max(0)),
                            w,
                            h,
                        );
                        ui.normal = ui.outer;
                        ui.dirty = true;
                    }
                }
                Hit::Child(i, part) => {
                    let c = &mut ui.controls[i];
                    if c.kind == Kind::Edit {
                        c.caret = c.char_at(x - area.left - c.rect.left);
                        ui.dirty = true;
                    } else if c.kind == Kind::Scroll && part == 5 {
                        let offset = if c.vertical() {
                            y - area.top - c.rect.top
                        } else {
                            x - area.left - c.rect.left
                        };
                        self.scroll_control(i, 5, offset);
                        return Ok(true);
                    }
                }
                _ => {}
            }
        } else {
            let down = ui.down;
            ui.down = Hit::None;
            ui.dirty = true;
            if down == hit {
                match hit {
                    Hit::Answer(i) => {
                        let id = ui.dialog.as_ref().unwrap().buttons[i].1;
                        self.answer(id);
                        return Ok(true);
                    }
                    Hit::Caption(n) => {
                        if let Some(d) = &ui.dialog {
                            if let Some(id) = d.cancel() {
                                self.answer(id);
                            }
                        } else {
                            self.caption_action(n)?;
                        }
                        return Ok(true);
                    }
                    Hit::Title if ui.minimized => {
                        self.caption_action(0)?;
                        return Ok(true);
                    }
                    Hit::Child(i, _) => {
                        self.click_control(i);
                        return Ok(true);
                    }
                    Hit::Menu(i) | Hit::Item(i) => {
                        let item = if matches!(hit, Hit::Menu(_)) {
                            ui.menu_items()[i].1
                        } else {
                            ui.popup_items()[i].1
                        };
                        if item.flags & 0x813 == 0 {
                            let cmd = item.command;
                            ui.popup = None;
                            if let Some(w) = &self.gui.window {
                                self.gui.post(
                                    [w.hwnd, WM_COMMAND, cmd, 0],
                                    (self.clock_us / 1000) as u32,
                                );
                            }
                        }
                        return Ok(true);
                    }
                    _ => {}
                }
            }
            if matches!(down, Hit::Child(..) | Hit::Title | Hit::Caption(_)) {
                return Ok(true);
            }
        }
        if hit == Hit::Client && ui.popup.is_none() {
            let lp = (x - area.left) as u16 as u32 | (((y - area.top) as u32) << 16);
            if let Some(w) = self.gui.window.as_ref().filter(|w| w.visible) {
                self.post_input_to(w.hwnd, id, wp, lp);
            }
        }
        Ok(true)
    }

    pub(crate) fn system_key(&mut self, msg: u32, key: u32) -> bool {
        let ui = &mut self.classic;
        // Enter/Esc may release after the next host frame, by which time
        // MessageBox has already returned and the owner is active again.
        if ui.dismiss_key == Some(key) && msg == WM_KEYUP {
            ui.dismiss_key = None;
            return true;
        }
        if let Some(d) = &mut ui.dialog {
            let answer = if msg == WM_CLOSE {
                d.cancel()
            } else if msg == WM_KEYDOWN {
                match key {
                    13 | 32 => Some(d.buttons[d.focus].1),
                    27 => d.cancel(),
                    9 | 37 | 39 => {
                        d.focus = (d.focus + if key == 37 { d.buttons.len() - 1 } else { 1 })
                            % d.buttons.len();
                        ui.dirty = true;
                        None
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some(answer) = answer {
                if msg == WM_KEYDOWN {
                    ui.dismiss_key = Some(key);
                }
                self.answer(answer);
            }
            return true;
        }
        if !matches!(msg, WM_KEYDOWN | WM_KEYUP | WM_CHAR) || ui.controls.is_empty() {
            return false;
        }
        if msg != WM_CHAR {
            if key == 16 {
                ui.shift = msg == WM_KEYDOWN;
                return true;
            }
            if key == 17 {
                ui.ctrl = msg == WM_KEYDOWN;
                return true;
            }
        }
        if msg == WM_KEYDOWN {
            if key == 27 && ui.popup.is_some() {
                ui.reset_capture();
                return true;
            }
            if key == 9 {
                let n = ui.controls.len();
                let start = ui.focus.unwrap_or(if ui.shift { 0 } else { n - 1 });
                for i in 1..=n {
                    let j = (start + if ui.shift { n - i } else { i }) % n;
                    let c = &ui.controls[j];
                    if c.interactive() && c.style & 0x10000 != 0 {
                        ui.focus_on(Some(j), self.clock_us / 1000);
                        break;
                    }
                }
                return true;
            }
            if key == 13 {
                let def = ui
                    .focus
                    .filter(|&i| {
                        ui.controls[i].kind == Kind::Button && ui.controls[i].style & 15 <= 1
                    })
                    .or_else(|| {
                        ui.controls.iter().position(|c| {
                            c.kind == Kind::Button && c.style & 15 == 1 && c.interactive()
                        })
                    });
                if let Some(i) = def {
                    self.click_control(i);
                    return true;
                }
            }
        }
        let Some(i) = ui.focus else { return false };
        if (37..=40).contains(&key) && msg != WM_CHAR && ui.controls[i].radio() {
            if msg == WM_KEYDOWN {
                let group = ui.group_range(i);
                let count = group.len();
                for step in 1..count {
                    let delta = if key < 39 { count - step } else { step };
                    let j = group.start + (i - group.start + delta) % count;
                    let next = &ui.controls[j];
                    if next.radio() && next.interactive() {
                        ui.focus_on(Some(j), self.clock_us / 1000);
                        self.click_control(j);
                        break;
                    }
                }
            }
            return true;
        }
        let c = &mut ui.controls[i];
        if !c.interactive() {
            return false;
        }
        if c.kind == Kind::Button && key == 32 {
            if msg == WM_KEYDOWN {
                ui.down = Hit::Child(i, 0);
                ui.over = ui.down;
                ui.dirty = true;
            } else if msg == WM_KEYUP && ui.down == Hit::Child(i, 0) {
                ui.reset_capture();
                self.click_control(i);
            }
            return true;
        }
        if c.kind == Kind::Scroll && (37..=40).contains(&key) {
            if msg == WM_KEYDOWN {
                self.scroll_control(i, if key < 39 { 0 } else { 1 }, 0);
            }
            return true;
        }
        if c.kind != Kind::Edit {
            return false;
        }
        let len = c.text.chars().count();
        let old = c.text.clone();
        if msg == WM_CHAR {
            if c.style & 0x0004 != 0 && (key == 13 || key == 10) {
                c.replace("\n");
            } else if let Some(ch) = char::from_u32(key).filter(|c| !c.is_control()) {
                c.replace(&ch.to_string());
            }
        } else if msg == WM_KEYDOWN {
            match key {
                13 if c.style & 0x0004 != 0 => c.replace("\n"),
                65 if ui.ctrl => c.select(0, len),
                8 | 46 => {
                    if c.caret == c.anchor {
                        c.anchor = if key == 8 {
                            c.caret.saturating_sub(1)
                        } else {
                            (c.caret + 1).min(len)
                        };
                    }
                    c.replace("");
                }
                35..=37 | 39 => {
                    let next = match key {
                        35 => len,
                        36 => 0,
                        37 => c.caret.saturating_sub(1),
                        _ => (c.caret + 1).min(len),
                    };
                    c.select(if ui.shift { c.anchor } else { next }, next);
                }
                27 => return false,
                _ => {}
            }
        }
        let changed = c.text != old;
        ui.focus_on(Some(i), self.clock_us / 1000);
        if changed {
            self.notify_control(i, 0x300);
        }
        true
    }
}
