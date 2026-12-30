//! One GUI thread, with a single top-level client surface.
use crate::{gdi::Rect, Machine, Result};
use std::collections::{BTreeMap, VecDeque};

pub const WM_CREATE: u32 = 1;
pub const WM_DESTROY: u32 = 2;
pub const WM_ACTIVATE: u32 = 6;
pub const WM_SETFOCUS: u32 = 7;
pub const WM_PAINT: u32 = 15;
pub const WM_CLOSE: u32 = 16;
pub const WM_QUIT: u32 = 18;
pub const WM_ACTIVATEAPP: u32 = 0x1c;
pub const WM_DISPLAYCHANGE: u32 = 0x7e;
pub const WM_KEYDOWN: u32 = 0x100;
pub const WM_KEYUP: u32 = 0x101;
pub const WM_CHAR: u32 = 0x102;
pub const WM_TIMER: u32 = 0x113;
pub const WM_MOUSEMOVE: u32 = 0x200;
pub const WM_LBUTTONDOWN: u32 = 0x201;
pub const WM_LBUTTONUP: u32 = 0x202;

pub const WM_LBUTTONDBLCLK: u32 = 0x203;
pub const WM_RBUTTONDOWN: u32 = 0x204;
pub const WM_RBUTTONUP: u32 = 0x205;
pub const WM_RBUTTONDBLCLK: u32 = 0x206;
pub const WM_MBUTTONDOWN: u32 = 0x207;
pub const WM_MBUTTONUP: u32 = 0x208;
pub const WM_MBUTTONDBLCLK: u32 = 0x209;
pub const WM_MOUSEWHEEL: u32 = 0x20a;
pub const WM_XBUTTONDOWN: u32 = 0x20b;
pub const WM_XBUTTONUP: u32 = 0x20c;
pub const WM_XBUTTONDBLCLK: u32 = 0x20d;
pub const WM_MOUSEHWHEEL: u32 = 0x20e;

pub(crate) struct Class {
    pub style: u32,
    pub name: String,
    pub proc: u32,
    pub background: u32,
    pub instance: u32,
    pub menu_res: Option<crate::rsrc::ResId>,
}

pub(crate) struct Window {
    pub class_style: u32,
    pub hwnd: u32,
    pub owner: u32,
    pub title: String,
    pub proc: u32,
    pub background: u32,
    pub style: u32,
    pub ex_style: u32,
    pub menu: u32,
    pub outer: Rect,
    pub bounds: Rect,
    pub visible: bool,
    pub enabled: bool,
    pub destroying: bool,
    pub invalid: Option<Rect>,
    pub erase: bool,
    pub longs: BTreeMap<i32, u32>,
}

#[derive(Clone, Copy)]
pub(crate) struct Message {
    pub fields: [u32; 4],
    pub time: u32,
    pub point: [u32; 2],
}

pub(crate) struct Timer {
    pub period: u64,
    pub next: u64,
    pub proc: u32,
}

#[derive(Default)]
pub(crate) struct Gui {
    pub classes: BTreeMap<u32, Class>,
    pub window: Option<Window>,
    pub secondary: BTreeMap<u32, Window>,
    pub z_order: Vec<u32>, // secondary top-level HWNDs back-to-front
    pub capture: u32,
    pub last_press: Option<u32>,
    pub message_point: [u32; 2],
    pub cursor_warp: Option<[u32; 2]>,
    pub sequence: u32,
    pub queue: VecDeque<Message>,
    pub pending_activate: Vec<(u32, u32, [u32; 4])>,
    pub timers: BTreeMap<(u32, u32), Timer>,
    pub point: [u32; 2],
}

impl Gui {
    pub fn window(&self, hwnd: u32) -> Result<&Window> {
        self.window
            .as_ref()
            .filter(|w| w.hwnd == hwnd)
            .or_else(|| self.secondary.get(&hwnd))
            .ok_or_else(|| format!("unknown HWND {hwnd:#x}"))
    }

    pub fn window_mut(&mut self, hwnd: u32) -> Result<&mut Window> {
        if self.window.as_ref().is_some_and(|w| w.hwnd == hwnd) {
            return Ok(self.window.as_mut().unwrap());
        }
        self.secondary
            .get_mut(&hwnd)
            .ok_or_else(|| format!("unknown HWND {hwnd:#x}"))
    }

    pub fn is_primary(&self, hwnd: u32) -> bool {
        self.window.as_ref().is_some_and(|w| w.hwnd == hwnd)
    }

    pub fn bring_to_front(&mut self, hwnd: u32) {
        if self.secondary.contains_key(&hwnd) {
            self.z_order.retain(|&h| h != hwnd);
            self.z_order.push(hwnd);
        }
    }

    pub fn top_visible(&self) -> Option<&Window> {
        for &h in self.z_order.iter().rev() {
            if let Some(w) = self
                .secondary
                .get(&h)
                .filter(|w| w.visible && !w.destroying)
            {
                return Some(w);
            }
        }
        self.window.as_ref().filter(|w| w.visible && !w.destroying)
    }

    pub fn post(&mut self, fields: [u32; 4], time: u32) {
        let msg = Message {
            fields,
            time,
            point: self.point,
        };
        let [hwnd, id, wp, _] = fields;
        if id == WM_MOUSEMOVE
            && self
                .queue
                .back()
                .is_some_and(|m| m.fields[..2] == fields[..2])
        {
            self.queue.pop_back();
        }
        if matches!(id, WM_PAINT | WM_TIMER)
            && self.queue.iter().any(|m| m.fields[..3] == [hwnd, id, wp])
        {
            return;
        }
        self.queue.push_back(msg);
    }

    pub fn invalidate(&mut self, hwnd: u32, area: Option<Rect>, erase: bool, time: u32) {
        let Some(w) = self
            .window
            .as_mut()
            .filter(|w| w.hwnd == hwnd)
            .or_else(|| self.secondary.get_mut(&hwnd))
        else {
            return;
        };
        let r = area.unwrap_or(w.bounds).intersection(w.bounds);
        if r.empty() {
            return;
        }
        w.invalid = Some(w.invalid.map_or(r, |old| old.union(r)));
        w.erase |= erase;
        if w.visible {
            self.post([hwnd, WM_PAINT, 0, 0], time);
        }
    }

    pub fn discard_target(&mut self, hwnd: u32) {
        if self.capture == hwnd {
            self.capture = 0;
        }
        self.queue.retain(|msg| msg.fields[0] != hwnd);
        self.timers.retain(|&(target, _), _| target != hwnd);
        self.pending_activate
            .retain(|&(target, _, _)| target != hwnd);
    }

    pub fn remove_paint(&mut self, hwnd: u32) {
        self.queue.retain(|m| m.fields[..2] != [hwnd, WM_PAINT]);
    }

    pub fn tick(&mut self, now: u64) {
        let mut ready = Vec::new();
        for (&(hwnd, id), timer) in &mut self.timers {
            if now >= timer.next {
                timer.next = now + timer.period;
                ready.push([hwnd, WM_TIMER, id, timer.proc]);
            }
        }
        for fields in ready {
            self.post(fields, now as u32);
        }
    }

    pub fn matches(m: &Message, hwnd: u32, min: u32, max: u32) -> bool {
        let [target, id, ..] = m.fields;
        id == WM_QUIT
            || ((hwnd == 0 || hwnd == target || (hwnd == u32::MAX && target == 0))
                && ((min == 0 && max == 0) || (min..=max).contains(&id)))
    }
}

impl Machine {
    /// A guest warp moves the virtual cursor without generating physical
    /// DirectInput motion. The browser can apply it while pointer-locked.
    pub fn take_cursor_warp(&mut self) -> Option<u32> {
        let [x, y] = self.gui.cursor_warp.take()?;
        Some(x | (y << 16))
    }

    pub fn has_timers(&self) -> bool {
        !self.gui.timers.is_empty()
    }

    pub fn window_title(&self) -> Option<&str> {
        self.gui
            .window
            .as_ref()
            .filter(|w| w.visible)
            .map(|w| w.title.as_str())
            .or_else(|| {
                self.gui
                    .z_order
                    .iter()
                    .rev()
                    .find_map(|h| self.gui.secondary.get(h).filter(|w| w.visible))
                    .map(|w| w.title.as_str())
            })
            .or_else(|| self.classic.dialog.as_ref().map(|d| d.title.as_str()))
    }

    /// Timestamped input from the native or browser host. Mouse coordinates are client pixels.
    pub fn post_input(&mut self, id: u32, wp: u32, lp: u32) -> bool {
        if self.system_key(id, wp) {
            return true;
        }
        let Some(hwnd) = self.gui.top_visible().map(|w| w.hwnd) else {
            return false;
        };
        if (WM_MOUSEMOVE..=WM_MOUSEHWHEEL).contains(&id) {
            self.gui.point = [lp as i16 as i32 as u32, (lp as i32 >> 16) as u32];
        }
        self.post_input_to(hwnd, id, wp, lp)
    }

    pub(crate) fn post_input_to(&mut self, hwnd: u32, id: u32, wp: u32, lp: u32) -> bool {
        match id {
            WM_MOUSEMOVE..=WM_MOUSEHWHEEL => {}
            WM_KEYDOWN | WM_KEYUP | WM_CLOSE | WM_TIMER => {}
            _ => return false,
        }
        self.queue_input(hwnd, id, wp, lp)
    }

    pub(crate) fn queue_input(&mut self, hwnd: u32, id: u32, wp: u32, lp: u32) -> bool {
        if self.gui.queue.len() >= 4096 && id != WM_CLOSE {
            return false;
        }
        // Host timing only identifies a candidate. A double click must hit
        // the same window twice and its class must opt in with CS_DBLCLKS.
        let id = match id {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                self.gui.last_press = Some(hwnd);
                id
            }
            WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK | WM_XBUTTONDBLCLK => {
                let enabled = if let Some(i) = self.classic.child(hwnd) {
                    self.classic.controls[i]
                        .class_atom
                        .and_then(|atom| self.gui.classes.get(&atom))
                        .is_none_or(|c| c.style & 8 != 0)
                } else {
                    self.gui.window(hwnd).is_ok_and(|w| w.class_style & 8 != 0)
                };
                if self.gui.last_press.take() == Some(hwnd) && enabled {
                    id
                } else {
                    id - 2
                }
            }
            _ => id,
        };
        self.gui
            .post([hwnd, id, wp, lp], (self.clock_us / 1000) as u32);
        true
    }

    /// Account for host idle time. Sleep already charges its delay at the thunk.
    pub fn advance_time(&mut self, ms: u32) {
        self.clock_us += u64::from(ms) * 1000;
        self.gui.tick(self.clock_us / 1000);
        if self.classic.caret_active() && self.clock_us / 1000 >= self.classic.blink_at {
            self.classic.blink = !self.classic.blink;
            self.classic.blink_at = self.clock_us / 1000 + 500;
            self.classic.dirty = true;
        }
    }

    pub fn framebuffer(&self) -> Option<(u32, u32, &[u8])> {
        self.window_title()?;
        if self.direct_primary() {
            return self.graphics.framebuffer();
        }
        self.composed().or_else(|| self.graphics.framebuffer())
    }

    /// Consume the damage rectangle, expressed as [x, y, width, height].
    pub fn take_dirty_rect(&mut self) -> Option<[u32; 4]> {
        self.window_title()?;
        if self.direct_primary() {
            return self.graphics.take_dirty();
        }
        if let Some(s) = &mut self.classic.screen {
            let r = s.dirty.take()?;
            return Some([r.left as u32, r.top as u32, r.w() as u32, r.h() as u32]);
        }
        self.graphics.take_dirty()
    }
}
