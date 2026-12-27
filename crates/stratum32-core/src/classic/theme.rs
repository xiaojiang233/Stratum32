//! Windows 2000 Classic palette. Colors stay in guest COLORREF (00BBGGRR) order.
use super::font::measure;
use crate::{
    gdi::{Painter, Rect},
    Result,
};

pub(crate) const fn rgb(hex: u32) -> u32 {
    hex.swap_bytes() >> 8
}
pub(crate) const FACE: u32 = rgb(0xd4d0c8);
pub(crate) const LIGHT: u32 = rgb(0xdfddd5);
pub(crate) const WHITE: u32 = rgb(0xffffff);
pub(crate) const SHADOW: u32 = rgb(0x808080);
pub(crate) const DARK: u32 = rgb(0x404040);
pub(crate) const BLACK: u32 = 0;
pub(crate) const ACTIVE: u32 = rgb(0x0a246a);
const GRADIENT: u32 = rgb(0xa6caf0);
pub(crate) const SILVER: u32 = rgb(0xc0c0c0);
pub(crate) const CAPTION_HEIGHT: i32 = 19;
pub(crate) const MENU_HEIGHT: i32 = 20;
pub(crate) const FRAME_WIDTH: i32 = 4;
pub(crate) const EDGE_WIDTH: i32 = 2;
pub(crate) const SCROLL_SIZE: i32 = 17;
pub(crate) const DESKTOP: u32 = rgb(0x3a6ea5);
pub(crate) const ICON_RED: u32 = rgb(0xcc0000);
pub(crate) const ICON_BLUE: u32 = rgb(0x0000cc);
pub(crate) const ICON_YELLOW: u32 = rgb(0xffff00);

pub(crate) fn system_color(index: u32) -> Result<u32> {
    match index {
        0 | 4 | 10 | 11 | 15 | 30 => Ok(FACE),
        1 | 12 => Ok(DESKTOP),
        2 | 13 | 29 => Ok(ACTIVE),
        3 | 16 | 17 => Ok(SHADOW),
        5 | 9 | 14 | 20 => Ok(WHITE),
        6..=8 | 18 | 23 => Ok(BLACK),
        19 | 28 => Ok(SILVER),
        21 => Ok(DARK),
        22 => Ok(LIGHT),
        24 => Ok(rgb(0xffffe1)),
        26 => Ok(rgb(0x0000ff)),
        27 => Ok(GRADIENT),
        _ => Err(format!("unsupported system color {index}")),
    }
}
#[derive(Clone, Copy)]
pub(crate) enum Edge {
    Raised,
    Sunken,
    Pressed,
    Etched,
}
use Edge::*;

impl Rect {
    pub fn xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self::new(x, y, x + w, y + h)
    }
    pub fn w(self) -> i32 {
        self.right - self.left
    }
    pub fn h(self) -> i32 {
        self.bottom - self.top
    }
    pub fn inset(self, n: i32) -> Self {
        Self::new(self.left + n, self.top + n, self.right - n, self.bottom - n)
    }
    pub fn offset(self, x: i32, y: i32) -> Self {
        Self::new(self.left + x, self.top + y, self.right + x, self.bottom + y)
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && y >= self.top && x < self.right && y < self.bottom
    }
}

impl Painter<'_> {
    pub fn bar(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        self.fill(Rect::xywh(x, y, w, h), c);
    }
    pub fn rim(&mut self, r: Rect, tl: u32, br: u32) {
        if r.empty() {
            return;
        }
        self.bar(r.left, r.top, r.w(), 1, tl);
        self.bar(r.left, r.top, 1, r.h(), tl);
        self.bar(r.left, r.bottom - 1, r.w(), 1, br);
        self.bar(r.right - 1, r.top, 1, r.h(), br);
    }
    pub fn draw_edge(&mut self, r: Rect, style: Edge) {
        let (a, b, c, d) = match style {
            Raised => (WHITE, DARK, LIGHT, SHADOW),
            Sunken => (SHADOW, WHITE, DARK, FACE),
            Pressed => (DARK, DARK, SHADOW, SHADOW),
            Etched => (SHADOW, WHITE, WHITE, SHADOW),
        };
        self.rim(r, a, b);
        self.rim(r.inset(1), c, d);
    }
    pub fn dotted(&mut self, r: Rect) {
        if r.empty() {
            return;
        }
        for x in r.left..r.right {
            for y in [r.top, r.bottom - 1] {
                self.bar(x, y, 1, 1, if (x + y) % 2 == 0 { BLACK } else { WHITE });
            }
        }
        for y in r.top..r.bottom {
            for x in [r.left, r.right - 1] {
                self.bar(x, y, 1, 1, if (x + y) % 2 == 0 { BLACK } else { WHITE });
            }
        }
    }
    pub fn caption_text(&mut self, x: i32, y: i32, text: &str, disabled: bool) {
        if disabled {
            self.label(x + 1, y + 1, text, WHITE, false);
        }
        self.label(x, y, text, if disabled { SHADOW } else { BLACK }, false);
    }
    pub fn push_button(
        &mut self,
        mut r: Rect,
        text: &str,
        default: bool,
        pressed: bool,
        focus: bool,
        disabled: bool,
    ) {
        if default {
            self.rim(r, BLACK, BLACK);
            r = r.inset(1);
        }
        self.fill(r, FACE);
        self.draw_edge(r, if pressed { Pressed } else { Raised });
        let delta = pressed as i32;
        let x = r.left + (r.w() - measure(text)) / 2 + delta;
        let y = r.top + (r.h() - 11) / 2 + delta;
        self.clipped(r.inset(2), |p| p.caption_text(x, y, text, disabled));
        if focus && !disabled {
            self.dotted(r.inset(4));
        }
    }
    pub fn caption(&mut self, r: Rect, text: &str, active: bool, dialog: bool) {
        let (a, b) = if active {
            (ACTIVE, GRADIENT)
        } else {
            (SHADOW, SILVER)
        };
        let width = (r.w() - 1).max(1) as u32;
        for i in 0..r.w() as u32 {
            let mut color = 0;
            for shift in [0, 8, 16] {
                let (start, end) = ((a >> shift) & 255, (b >> shift) & 255);
                color |= ((start * (width - i) + end * i + width / 2) / width) << shift;
            }
            self.bar(r.left + i as i32, r.top, 1, r.h(), color);
        }
        let (x, y) = (r.left + 2, r.top + 2);
        if !dialog {
            self.bar(x, y, 16, 16, BLACK);
            self.bar(x + 1, y + 1, 14, 14, WHITE);
            self.bar(x + 1, y + 1, 14, 4, ACTIVE);
            self.bar(x + 11, y + 2, 3, 2, FACE);
            self.bar(x + 2, y + 6, 12, 7, FACE);
            self.bar(x + 3, y + 7, 4, 5, DESKTOP);
            self.bar(x + 8, y + 7, 5, 1, SHADOW);
            self.bar(x + 8, y + 9, 4, 1, SHADOW);
        }
        self.clipped(r.inset(1), |p| {
            p.label(
                x + if dialog { 1 } else { 20 },
                r.top + 4,
                text,
                if active { WHITE } else { SILVER },
                true,
            )
        });
    }
    pub fn caption_button(&mut self, r: Rect, kind: u8, down: bool, over: bool) {
        self.fill(r, if over && !down { LIGHT } else { FACE });
        self.draw_edge(r, if down { Pressed } else { Raised });
        let (x, y) = (r.left + 4 + down as i32, r.top + 3 + down as i32);
        match kind {
            0 => self.bar(x - 1, y + 6, 6, 2, BLACK),
            1 => {
                self.rim(Rect::xywh(x - 1, y, 9, 8), BLACK, BLACK);
                self.bar(x - 1, y + 1, 9, 1, BLACK);
            }
            2 | 4 => {
                // A dialog without IDCANCEL (for example MB_YESNO) disables Close.
                for offset in (0..=i32::from(kind == 4)).rev() {
                    let color = if kind == 2 {
                        BLACK
                    } else if offset == 1 {
                        WHITE
                    } else {
                        SHADOW
                    };
                    for i in 0..7 {
                        self.bar(x + i + offset, y + i + offset, 2, 1, color);
                        self.bar(x + 6 - i + offset, y + i + offset, 2, 1, color);
                    }
                }
            }
            _ => {
                for (dx, dy) in [(2, 0), (-1, 3)] {
                    let rect = Rect::xywh(x + dx, y + dy, 7, 6);
                    self.fill(rect, FACE);
                    self.rim(rect, BLACK, BLACK);
                    self.bar(x + dx, y + dy + 1, 7, 1, BLACK);
                }
            }
        }
    }
}
