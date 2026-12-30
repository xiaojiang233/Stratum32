mod control;
mod dialog;
pub(crate) mod font;
mod input;
pub(crate) mod theme;

use crate::{
    gdi::{Bitmap, Painter, Rect, Storage},
    Machine, Result,
};
pub(crate) use control::{Control, Kind};
pub(crate) use dialog::Dialog;
use font::measure;
use std::collections::BTreeMap;
use theme::*;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Hit {
    #[default]
    None,
    Caption(u8),
    Title,
    SecondaryTitle(u32),
    SecondaryClose(u32),
    SecondaryMenu(u32, usize),
    SecondaryItem(u32, usize),
    Menu(usize),
    Item(usize),
    Child(usize, u8),
    Answer(usize),
    Client,
}

pub(crate) fn secondary_border(style: u32) -> i32 {
    if style & 0x40000 != 0 {
        FRAME_WIDTH
    } else if style & 0x400000 != 0 {
        3
    } else if style & 0x800000 != 0 {
        1
    } else {
        0
    }
}

pub(crate) fn secondary_menu_bar(w: &crate::gui::Window) -> Option<Rect> {
    if w.menu == 0 || w.style & 0xc00000 != 0xc00000 {
        return None;
    }
    let b = secondary_border(w.style);
    Some(Rect::xywh(
        w.outer.left + b,
        w.outer.top + b + CAPTION_HEIGHT,
        w.outer.w() - b * 2,
        MENU_HEIGHT,
    ))
}

/// Returns (title_bar, close_button, client_area) in desktop pixels for a secondary top-level window.
pub(crate) fn secondary_rects(w: &crate::gui::Window) -> (Rect, Option<Rect>, Rect) {
    let outer = w.outer;
    let b = secondary_border(w.style);
    let has_cap = w.style & 0xc00000 == 0xc00000;
    let cap_h = if has_cap { CAPTION_HEIGHT } else { 0 };
    let menu_h = if has_cap && w.menu != 0 && outer.h() > b * 2 + cap_h + MENU_HEIGHT + 16 {
        MENU_HEIGHT
    } else {
        0
    };
    let title_bar = Rect::xywh(outer.left + b, outer.top + b, outer.w() - b * 2, cap_h);
    let close = (has_cap && w.style & 0x80000 != 0)
        .then(|| Rect::xywh(title_bar.right - 18, title_bar.top + 2, 16, 14));
    let raw_client = Rect::new(
        outer.left + b,
        outer.top + b + cap_h + menu_h,
        outer.right - b,
        outer.bottom - b,
    );
    let client = if w.ex_style & 0x200 != 0 {
        raw_client.inset(EDGE_WIDTH)
    } else {
        raw_client
    };
    (title_bar, close, client)
}

pub(crate) struct Item {
    pub name: String,
    pub command: u32,
    pub flags: u32,
}

#[derive(Default)]
pub(crate) struct Classic {
    pub screen: Option<Bitmap>,
    pub dirty: bool,
    pub outer: Rect,
    normal: Rect,
    pub style: u32,
    client_edge: bool,
    pub menu: u32,
    pub menus: BTreeMap<u32, Vec<Item>>,
    pub controls: Vec<Control>,
    // Keep control indices (focus, capture and tab order) stable across z-order changes.
    child_order: Vec<usize>,
    pub focus: Option<usize>,
    pub dialog: Option<Dialog>,
    pub reply: Option<u32>,
    dismiss_key: Option<u32>,
    pub inactive: bool,
    minimized: bool,
    maximized: bool,
    over: Hit,
    down: Hit,
    pub popup: Option<usize>,
    pub secondary_popup: Option<(u32, usize)>,
    drag: (i32, i32),
    pub blink: bool,
    pub blink_at: u64,
    shift: bool,
    ctrl: bool,
    pub glyphs: BTreeMap<char, (usize, Vec<u8>)>,
}
impl Classic {
    pub fn setup(&mut self, ex_style: u32, style: u32, menu: u32, w: i32, h: i32) -> Result<Rect> {
        if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
            return Err("invalid window extent".into());
        }
        self.style = style;
        self.client_edge = ex_style & 0x200 != 0; // WS_EX_CLIENTEDGE
        self.menu = menu;
        let pad = if self.border() != 0 || menu != 0 || self.client_edge {
            20
        } else {
            0
        };
        self.outer = Rect::xywh(pad, pad, w, h);
        self.normal = self.outer;
        let client = self.client();
        if client.empty() {
            return Err("window smaller than its non-client area".into());
        }
        if pad != 0 {
            self.screen = Some(Bitmap::host(w + pad * 2, h + pad * 2)?);
        }
        self.dirty = true;
        Ok(client)
    }
    pub fn ensure_screen(&mut self) -> Result<()> {
        if self.screen.is_none() {
            let (w, h) = if self.outer.empty() {
                (480, 230)
            } else {
                (self.outer.w(), self.outer.h())
            };
            self.screen = Some(Bitmap::host(w, h)?);
        }
        self.dirty = true;
        Ok(())
    }
    pub fn push_child(&mut self, c: Control) {
        self.child_order.push(self.controls.len());
        self.controls.push(c);
    }
    fn children(&self) -> impl DoubleEndedIterator<Item = (usize, &Control)> {
        self.child_order.iter().map(|&i| (i, &self.controls[i]))
    }
    pub fn raise_child(&mut self, i: usize) {
        self.child_order.retain(|&j| j != i);
        self.child_order.push(i);
        self.dirty = true;
    }
    pub fn child(&self, id: u32) -> Option<usize> {
        self.controls.iter().position(|c| id != 0 && c.handle == id)
    }
    fn border(&self) -> i32 {
        if self.style & 0x40000 != 0 {
            FRAME_WIDTH
        } else if self.style & 0x400000 != 0 {
            3
        } else if self.style & 0x800000 != 0 {
            1
        } else {
            0
        }
    }
    fn caption(&self) -> bool {
        self.style & 0xc00000 == 0xc00000
    }
    fn title_bar(&self) -> Rect {
        let r = self.outer.inset(self.border());
        Rect::xywh(
            r.left,
            r.top,
            r.w(),
            if self.caption() { CAPTION_HEIGHT } else { 0 },
        )
    }
    fn menu_bar(&self) -> Rect {
        let t = self.title_bar();
        Rect::xywh(
            t.left,
            t.bottom,
            t.w(),
            if self.menu != 0 { MENU_HEIGHT } else { 0 },
        )
    }
    pub fn client(&self) -> Rect {
        let m = self.menu_bar();
        let r = Rect::new(m.left, m.bottom, m.right, self.outer.bottom - self.border());
        if self.client_edge {
            r.inset(EDGE_WIDTH)
        } else {
            r
        }
    }
    fn buttons(&self) -> Vec<(u8, Rect)> {
        let r = self.title_bar();
        if !self.caption() || self.style & 0x80000 == 0 {
            return vec![];
        }
        let x = r.right - 18;
        let mut buttons = vec![(2, Rect::xywh(x, r.top + 2, 16, 14))];
        if self.style & 0x10000 != 0 {
            buttons.push((1, Rect::xywh(x - 18, r.top + 2, 16, 14)));
        }
        if self.style & 0x20000 != 0 {
            buttons.push((0, Rect::xywh(x - 34, r.top + 2, 16, 14)));
        }
        buttons
    }
    fn menu_items(&self) -> Vec<(Rect, &Item)> {
        let r = self.menu_bar();
        let mut x = r.left;
        self.menus
            .get(&self.menu)
            .into_iter()
            .flatten()
            .map(|item| {
                let width = measure(&item.name) + 16;
                let rect = Rect::xywh(x, r.top, width, 18);
                x += width;
                (rect, item)
            })
            .collect()
    }
    fn popup_items(&self) -> Vec<(Rect, &Item)> {
        let Some(i) = self.popup else { return vec![] };
        let Some(&(r, item)) = self.menu_items().get(i) else {
            return vec![];
        };
        let mut y = r.bottom + 2;
        let Some(items) = self.menus.get(&item.command) else {
            return vec![];
        };
        let width = items
            .iter()
            .map(|item| measure(&item.name) + 40)
            .max()
            .unwrap_or(0)
            .max(132);
        let x = r.left.min(self.outer.right - width - 4);
        items
            .iter()
            .map(|item| {
                let h = if item.flags & 0x800 != 0 { 7 } else { 20 };
                let row = Rect::xywh(x + 2, y, width, h);
                y += h;
                (row, item)
            })
            .collect()
    }
    fn paint(
        &self,
        p: &mut Painter,
        primary_hwnd: u32,
        title: Option<&str>,
        client: Option<(u32, u32, &[u8])>,
    ) {
        let down = if self.down == self.over || matches!(self.down, Hit::Child(_, 5)) {
            self.down
        } else {
            Hit::None
        };
        let Some(title) = title else {
            if let Some(d) = &self.dialog {
                d.draw(p, down, self.over, !self.inactive);
            }
            return;
        };
        let active = self.dialog.is_none() && !self.inactive;
        let outer = self.outer;
        p.fill(outer, FACE);
        match self.border() {
            1 => p.rim(outer, BLACK, BLACK),
            3 | 4 => p.draw_edge(outer, Edge::Raised),
            _ => {}
        }
        if self.caption() {
            let t = self.title_bar();
            if !self.glyphs.is_empty() && title.chars().any(|ch| !font::has_builtin_glyph(ch)) {
                p.caption(t, "", active, false);
                p.label_cached(t.left + 4, t.top + 3, title, WHITE, true, &self.glyphs);
            } else {
                p.caption(t, title, active, false);
            }
            for (id, r) in self.buttons() {
                let kind = if (id == 1 && self.maximized) || (id == 0 && self.minimized) {
                    3
                } else {
                    id
                };
                p.caption_button(
                    r,
                    kind,
                    active && down == Hit::Caption(id),
                    active && self.over == Hit::Caption(id),
                );
            }
        }
        if !self.minimized {
            if self.menu != 0 {
                let menu = self.menu_bar();
                p.bar(menu.left, menu.bottom - 2, menu.w(), 1, SHADOW);
                p.bar(menu.left, menu.bottom - 1, menu.w(), 1, WHITE);
                for (i, (r, item)) in self.menu_items().into_iter().enumerate() {
                    let selected = self.popup == Some(i) || self.over == Hit::Menu(i);
                    if selected {
                        p.fill(r, ACTIVE);
                    }
                    p.label(
                        r.left + 8,
                        r.top + 3,
                        &item.name,
                        if selected { WHITE } else { BLACK },
                        false,
                    );
                }
            }
            let area = self.client();
            if self.client_edge {
                p.draw_edge(area.inset(-EDGE_WIDTH), Edge::Sunken);
            }
            if let Some((w, h, data)) = client {
                // A DirectDraw front buffer can have a different extent from the window.
                let source = Rect::xywh(area.left, area.top, w as i32, h as i32);
                p.client_rgba(area.intersection(source), w as usize, data);
            }
            p.clipped(area, |p| {
                for (i, c) in self.children().filter(|(_, c)| {
                    c.visible()
                        && (c.parent == primary_hwnd || c.parent == 0)
                        && !(c.kind == Kind::Button && c.style & 15 == 0x0b)
                }) {
                    let rect = c.rect.offset(area.left, area.top);
                    p.clipped(rect, |p| {
                        c.draw(
                            p,
                            rect,
                            i,
                            down,
                            active && self.focus == Some(i),
                            self.blink,
                        )
                    });
                }
            });
            let items = self.popup_items();
            if let (Some((first, _)), Some((last, _))) = (items.first(), items.last()) {
                let popup = first.union(*last).inset(-2);
                p.fill(popup, FACE);
                p.draw_edge(popup, Edge::Raised);
                for (idx, (r, item)) in items.into_iter().enumerate() {
                    if item.flags & 0x800 != 0 {
                        p.bar(r.left + 2, r.top + 3, r.w() - 4, 1, SHADOW);
                        p.bar(r.left + 2, r.top + 4, r.w() - 4, 1, WHITE);
                    } else {
                        let sel = self.over == Hit::Item(idx);
                        if sel {
                            p.fill(r, ACTIVE);
                        }
                        p.label(
                            r.left + 20,
                            r.top + 4,
                            &item.name,
                            if item.flags & 3 != 0 {
                                SHADOW
                            } else if sel {
                                WHITE
                            } else {
                                BLACK
                            },
                            false,
                        );
                    }
                }
            }
        }
        if let Some(d) = &self.dialog {
            d.draw(p, down, self.over, !self.inactive);
        }
    }
    pub(super) fn secondary_menu_items(&self, w: &crate::gui::Window) -> Vec<(Rect, &Item)> {
        let Some(r) = secondary_menu_bar(w) else {
            return vec![];
        };
        let mut x = r.left;
        self.menus
            .get(&w.menu)
            .into_iter()
            .flatten()
            .map(|item| {
                let width = measure(&item.name) + 16;
                let rect = Rect::xywh(x, r.top, width, 18);
                x += width;
                (rect, item)
            })
            .collect()
    }
    pub(super) fn secondary_popup_items(
        &self,
        w: &crate::gui::Window,
        menu_idx: usize,
    ) -> Vec<(Rect, &Item)> {
        let Some(&(r, item)) = self.secondary_menu_items(w).get(menu_idx) else {
            return vec![];
        };
        let mut y = r.bottom + 2;
        let Some(items) = self.menus.get(&item.command) else {
            return vec![];
        };
        let width = items
            .iter()
            .map(|item| measure(&item.name) + 40)
            .max()
            .unwrap_or(0)
            .max(132);
        let x = r.left.min(w.outer.right - width - 4).max(0);
        items
            .iter()
            .map(|item| {
                let h = if item.flags & 0x800 != 0 { 7 } else { 20 };
                let row = Rect::xywh(x + 2, y, width, h);
                y += h;
                (row, item)
            })
            .collect()
    }
    fn paint_secondary(
        &self,
        p: &mut Painter,
        w: &crate::gui::Window,
        active: bool,
        down: Hit,
        surface: Option<(u32, u32, &[u8])>,
    ) {
        let outer = w.outer;
        let b = secondary_border(w.style);
        let (title_bar, close, area) = secondary_rects(w);
        let is_child_dlg = w.style & 0x4000_0000 != 0;
        if w.ex_style & 0x20 == 0 && !is_child_dlg {
            p.fill(outer, FACE);
        }
        match b {
            1 => p.rim(outer, BLACK, BLACK),
            3 | 4 => p.draw_edge(outer, Edge::Raised),
            _ => {}
        }
        if title_bar.h() > 0 {
            if !self.glyphs.is_empty() && w.title.chars().any(|ch| !font::has_builtin_glyph(ch)) {
                p.caption(title_bar, "", active, false);
                p.label_cached(
                    title_bar.left + 4,
                    title_bar.top + 3,
                    &w.title,
                    WHITE,
                    true,
                    &self.glyphs,
                );
            } else {
                p.caption(title_bar, &w.title, active, false);
            }
            if let Some(close_r) = close {
                p.caption_button(
                    close_r,
                    2,
                    active && down == Hit::SecondaryClose(w.hwnd),
                    active && self.over == Hit::SecondaryClose(w.hwnd),
                );
            }
        }
        if let Some(menu) = secondary_menu_bar(w) {
            p.bar(menu.left, menu.bottom - 2, menu.w(), 1, SHADOW);
            p.bar(menu.left, menu.bottom - 1, menu.w(), 1, WHITE);
            for (i, (r, item)) in self.secondary_menu_items(w).into_iter().enumerate() {
                let selected = self.secondary_popup == Some((w.hwnd, i))
                    || self.over == Hit::SecondaryMenu(w.hwnd, i);
                if selected {
                    p.fill(r, ACTIVE);
                }
                p.label(
                    r.left + 8,
                    r.top + 3,
                    &item.name,
                    if selected { WHITE } else { BLACK },
                    false,
                );
            }
        }
        if w.ex_style & 0x200 != 0 {
            p.draw_edge(area.inset(-EDGE_WIDTH), Edge::Sunken);
        }
        if w.ex_style & 0x20 == 0 {
            if let Some((sw, _, data)) = surface {
                if is_child_dlg {
                    p.client_rgba_alpha(area, sw as usize, data);
                } else {
                    p.client_rgba(area, sw as usize, data);
                }
            }
        }
        p.clipped(area, |p| {
            for (i, c) in self.children().filter(|(_, c)| {
                let subclassed_static = c.kind == Kind::Static
                    && c.proc != 0
                    && !(0x7e00_0000..=0x7eff_ffff).contains(&c.proc);
                c.visible()
                    && c.parent == w.hwnd
                    && !(c.kind == Kind::Button && c.style & 15 == 0x0b)
                    && !subclassed_static
            }) {
                let rect = c.rect.offset(area.left, area.top);
                p.clipped(rect, |p| {
                    c.draw(
                        p,
                        rect,
                        i,
                        down,
                        active && self.focus == Some(i),
                        self.blink,
                    )
                });
            }
        });
        if let Some((ph, idx)) = self.secondary_popup {
            if ph == w.hwnd {
                let items = self.secondary_popup_items(w, idx);
                if let (Some((first, _)), Some((last, _))) = (items.first(), items.last()) {
                    let popup = first.union(*last).inset(-2);
                    p.fill(popup, FACE);
                    p.draw_edge(popup, Edge::Raised);
                    for (ri, (r, item)) in items.into_iter().enumerate() {
                        if item.flags & 0x800 != 0 {
                            p.bar(r.left + 2, r.top + 3, r.w() - 4, 1, SHADOW);
                            p.bar(r.left + 2, r.top + 4, r.w() - 4, 1, WHITE);
                        } else {
                            let sel = self.over == Hit::SecondaryItem(w.hwnd, ri);
                            if sel {
                                p.fill(r, ACTIVE);
                            }
                            p.label(
                                r.left + 20,
                                r.top + 4,
                                &item.name,
                                if item.flags & 3 != 0 {
                                    SHADOW
                                } else if sel {
                                    WHITE
                                } else {
                                    BLACK
                                },
                                false,
                            );
                        }
                    }
                }
            }
        }
    }
}

impl Machine {
    fn cache_missing_glyphs(&mut self, text: &str) {
        let Some(rasterize) = self.graphics.rasterize else {
            return;
        };
        for ch in text.chars() {
            if self.classic.glyphs.len() >= 2048 {
                break;
            }
            if !font::has_builtin_glyph(ch) && !self.classic.glyphs.contains_key(&ch) {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                let alpha = rasterize(s, 11, false);
                let w = alpha.len() / 11;
                if w > 0 {
                    self.classic.glyphs.insert(ch, (w, alpha));
                }
            }
        }
    }
    fn resize_screen(&mut self, w: i32, h: i32) -> Result<()> {
        let ui = &mut self.classic;
        if ui
            .screen
            .as_ref()
            .is_some_and(|s| (s.layout.width, s.layout.height) == (w, h))
        {
            return Ok(());
        }
        ui.screen = Some(Bitmap::host(w, h)?);
        ui.dirty = true;
        if let Some(d) = &mut ui.dialog {
            let dw = d.bounds.w().min(w);
            let dh = d.bounds.h().min(h);
            d.bounds = Rect::xywh((w - dw) / 2, (h - dh) / 2, dw, dh);
            d.previous_screen = None;
        }
        if ui.maximized || ui.minimized {
            self.apply_caption_rect()?;
        }
        Ok(())
    }

    pub(crate) fn restore_compact_screen(&mut self) -> Result<()> {
        let ui = &self.classic;
        if ui.screen.is_none() {
            return Ok(());
        }
        let r = ui.normal;
        let pad = if ui.border() != 0 || ui.menu != 0 || ui.client_edge {
            20
        } else {
            0
        };
        let mut w = r.right + pad;
        let mut h = r.bottom + pad;
        for win in self.gui.secondary.values() {
            w = w.max(win.outer.right);
            h = h.max(win.outer.bottom);
        }
        if let Some(dialog) = &ui.dialog {
            w = w.max(dialog.bounds.w() + 20);
            h = h.max(dialog.bounds.h() + 20);
        }
        if pad == 0
            && self.gui.secondary.is_empty()
            && ui.controls.is_empty()
            && ui.dialog.is_none()
        {
            self.classic.screen = None;
            if let Some(front) = &mut self.graphics.front {
                front.dirty = Some(front.layout.bounds());
            }
            return Ok(());
        }
        self.resize_screen(w.clamp(1, 4096), h.clamp(1, 4096))
    }

    pub(crate) fn compose_frame(&mut self) -> Result<()> {
        if self.window_title().is_none() || self.direct_primary() {
            return Ok(());
        }
        if self.display.fixed {
            let (w, h) = self.desktop_size();
            self.resize_screen(w, h)?;
        }
        if self.classic.screen.is_none() {
            return Ok(());
        }
        let damage = self.graphics.take_dirty();
        let mut sec_dirty = false;
        for bmp in self.graphics.surfaces.values_mut() {
            if bmp.dirty.take().is_some() {
                sec_dirty = true;
            }
        }
        let has_secondary = self.gui.secondary.values().any(|w| w.visible);
        if !self.classic.dirty && damage.is_none() && !sec_dirty {
            return Ok(());
        }
        if self.graphics.rasterize.is_some() {
            let mut texts = Vec::new();
            if let Some(w) = &self.gui.window {
                texts.push(w.title.clone());
            }
            for w in self.gui.secondary.values() {
                texts.push(w.title.clone());
            }
            for c in &self.classic.controls {
                texts.push(c.text.clone());
                texts.extend(c.items.iter().cloned());
            }
            for items in self.classic.menus.values() {
                texts.extend(items.iter().map(|i| i.name.clone()));
            }
            for t in texts {
                self.cache_missing_glyphs(&t);
            }
        }
        let mut screen = self.classic.screen.take().unwrap();
        let bounds = screen.layout.bounds();
        let primary_hwnd = self.gui.window.as_ref().map_or(0, |w| w.hwnd);
        let title = self
            .gui
            .window
            .as_ref()
            .filter(|w| w.visible)
            .map(|w| w.title.as_str());
        let top_sec = self
            .gui
            .z_order
            .iter()
            .rev()
            .copied()
            .find(|h| self.gui.secondary.get(h).is_some_and(|w| w.visible));
        let mut p = screen.painter(&mut self.memory, None)?;
        // GDI damage is in client coordinates. Window moves, control state and
        // popups can change pixels outside it and need a full desktop repaint.
        let clip = match damage {
            Some([x, y, w, h]) if !self.classic.dirty && !sec_dirty && !has_secondary => {
                let client = self.classic.client();
                Rect::xywh(
                    client.left + x as i32,
                    client.top + y as i32,
                    w as i32,
                    h as i32,
                )
                .intersection(client)
            }
            _ => bounds,
        };
        p.clipped(clip, |p| {
            p.fill(bounds, DESKTOP);
            self.classic
                .paint(p, primary_hwnd, title, self.graphics.framebuffer());
            for &hwnd in &self.gui.z_order {
                let Some(w) = self.gui.secondary.get(&hwnd).filter(|w| w.visible) else {
                    continue;
                };
                let surf = self.graphics.surfaces.get(&hwnd).and_then(|bmp| {
                    if let Storage::Host(data) = &bmp.data {
                        Some((
                            bmp.layout.width as u32,
                            bmp.layout.height as u32,
                            data.as_slice(),
                        ))
                    } else {
                        None
                    }
                });
                let down = self.classic.down;
                let active = top_sec == Some(hwnd) && !self.classic.inactive;
                self.classic.paint_secondary(p, w, active, down, surf);
            }
        });
        // Render any dropped ComboBox popup on top of sibling controls.
        let primary_area = self.classic.client();
        for (i, c) in self
            .classic
            .controls
            .iter()
            .enumerate()
            .filter(|(_, c)| c.visible() && c.kind == Kind::ComboBox && c.dropped)
        {
            let owner_area = if c.parent == primary_hwnd || c.parent == 0 {
                primary_area
            } else if let Some(w) = self.gui.secondary.get(&c.parent).filter(|w| w.visible) {
                secondary_rects(w).2
            } else {
                continue;
            };
            let rect = c.rect.offset(owner_area.left, owner_area.top);
            c.draw(
                &mut p,
                rect,
                i,
                self.classic.down,
                self.classic.focus == Some(i),
                self.classic.blink,
            );
        }
        self.classic.screen = Some(screen);
        self.classic.dirty = false;
        Ok(())
    }
    pub(crate) fn composed(&self) -> Option<(u32, u32, &[u8])> {
        let s = self.classic.screen.as_ref()?;
        let Storage::Host(data) = &s.data else {
            return None;
        };
        Some((s.layout.width as u32, s.layout.height as u32, data))
    }
    pub fn client_origin(&self) -> (i32, i32) {
        let r = self.classic.client();
        (r.left, r.top)
    }
}
