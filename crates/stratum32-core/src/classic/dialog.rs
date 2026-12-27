use super::{font::measure, theme::*, Hit};
use crate::gdi::{Bitmap, Painter, Rect};

pub(crate) struct Dialog {
    pub title: String,
    pub lines: Vec<String>,
    pub flags: u32,
    pub buttons: Vec<(&'static str, u32)>,
    pub focus: usize,
    pub bounds: Rect,
    // A modal box may need more space than its owner. Preserve the original
    // desktop so dismissing it restores the exact viewport without scaling.
    pub previous_screen: Option<Bitmap>,
}
impl Dialog {
    pub fn new(title: String, body: String, flags: u32, width: i32, height: i32) -> Self {
        let buttons = match flags & 15 {
            1 => vec![("OK", 1), ("Cancel", 2)],
            2 => vec![("Abort", 3), ("Retry", 4), ("Ignore", 5)],
            3 => vec![("Yes", 6), ("No", 7), ("Cancel", 2)],
            4 => vec![("Yes", 6), ("No", 7)],
            5 => vec![("Retry", 4), ("Cancel", 2)],
            6 => vec![("Cancel", 2), ("Try Again", 10), ("Continue", 11)],
            _ => vec![("OK", 1)],
        };
        let mut lines = Vec::new();
        let pad = if flags & 0xf0 != 0 { 84 } else { 38 };
        let limit = (width - pad - 24).clamp(30, 312);
        for paragraph in body.split('\n') {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                if !line.is_empty() && measure(&line) + 4 + measure(word) > limit {
                    lines.push(std::mem::take(&mut line));
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                for c in word.chars() {
                    line.push(c);
                    if measure(&line) >= limit {
                        lines.push(std::mem::take(&mut line));
                    }
                }
            }
            lines.push(line);
        }
        let widest = lines.iter().map(|l| measure(l)).max().unwrap_or(0);
        let w = (widest + pad)
            .max(measure(&title) + 60)
            .max(buttons.len() as i32 * 82 + 22)
            .max(234)
            .min(width);
        let h = (lines.len() as i32 * 15 + 95).clamp(131, 1000);
        let bounds = Rect::xywh((width - w) / 2, ((height - h) / 2).max(10), w, h);
        let focus = (((flags >> 8) & 3) as usize).min(buttons.len() - 1);
        Self {
            title,
            lines,
            flags,
            buttons,
            focus,
            bounds,
            previous_screen: None,
        }
    }
    pub fn button(&self, i: usize) -> Rect {
        Rect::xywh(
            self.bounds.left
                + (self.bounds.w() - self.buttons.len() as i32 * 82 + 7) / 2
                + i as i32 * 82,
            self.bounds.bottom - 39,
            75,
            23,
        )
    }
    pub fn close(&self) -> Rect {
        Rect::xywh(self.bounds.right - 22, self.bounds.top + 6, 16, 14)
    }
    pub fn cancel(&self) -> Option<u32> {
        if self.buttons.len() == 1 {
            Some(1)
        } else {
            self.buttons.iter().find(|(_, id)| *id == 2).map(|v| v.1)
        }
    }
    pub fn hit(&self, x: i32, y: i32) -> Hit {
        if self.cancel().is_some() && self.close().contains(x, y) {
            return Hit::Caption(2);
        }
        for i in 0..self.buttons.len() {
            if self.button(i).contains(x, y) {
                return Hit::Answer(i);
            }
        }
        Hit::None
    }
    pub fn draw(&self, p: &mut Painter, down: Hit, over: Hit, active: bool) {
        let r = self.bounds;
        p.fill(r, FACE);
        p.draw_edge(r, Edge::Raised);
        p.caption(
            Rect::xywh(r.left + 3, r.top + 3, r.w() - 6, CAPTION_HEIGHT),
            &self.title,
            active,
            true,
        );
        p.caption_button(
            self.close(),
            if self.cancel().is_some() { 2 } else { 4 },
            down == Hit::Caption(2),
            over == Hit::Caption(2),
        );
        let icon = self.flags & 0xf0;
        let center = r.top + 24 + (r.h() - 72) / 2;
        if icon != 0 {
            symbol(p, r.left + 33, center, icon);
        }
        let x = r.left + if icon != 0 { 64 } else { 18 };
        let top = center - self.lines.len() as i32 * 15 / 2;
        p.clipped(Rect::new(x, r.top + 24, r.right - 8, r.bottom - 42), |p| {
            for (i, line) in self.lines.iter().enumerate() {
                p.label(x, top + i as i32 * 15 + 2, line, BLACK, false);
            }
        });
        for (i, (name, _)) in self.buttons.iter().enumerate() {
            p.push_button(
                self.button(i),
                name,
                self.focus == i,
                down == Hit::Answer(i),
                self.focus == i,
                false,
            );
        }
    }
}

fn symbol(p: &mut Painter, x: i32, y: i32, kind: u32) {
    if kind == 0x30 {
        for i in 0..29 {
            let n = i / 2;
            p.bar(x - n - 1, y - 14 + i, n * 2 + 3, 1, BLACK);
            if (2..27).contains(&i) {
                p.bar(x - n, y - 14 + i, n * 2 + 1, 1, ICON_YELLOW);
            }
        }
        p.bar(x - 1, y - 5, 3, 10, BLACK);
        p.bar(x - 1, y + 7, 3, 3, BLACK);
        return;
    }
    for j in -16..=16 {
        for i in -16..=16 {
            let d = i * i + j * j;
            if d <= 241 {
                p.bar(
                    x + i,
                    y + j,
                    1,
                    1,
                    if d > 211 {
                        DARK
                    } else if kind == 0x10 {
                        ICON_RED
                    } else {
                        WHITE
                    },
                );
            }
        }
    }
    match kind {
        0x10 => {
            for i in -8..=8 {
                p.bar(x + i - 1, y + i, 3, 2, WHITE);
                p.bar(x - i - 1, y + i, 3, 2, WHITE);
            }
        }
        0x20 => {
            for (j, mask) in [14, 17, 17, 2, 4, 4, 0, 4].into_iter().enumerate() {
                for i in 0..5 {
                    if mask & (16 >> i) != 0 {
                        p.bar(x + i * 3 - 7, y + j as i32 * 3 - 11, 3, 3, ICON_BLUE);
                    }
                }
            }
        }
        _ => {
            p.bar(x - 2, y - 10, 5, 4, ICON_BLUE);
            p.bar(x - 2, y - 3, 5, 13, ICON_BLUE);
            p.bar(x - 5, y - 4, 8, 2, ICON_BLUE);
            p.bar(x - 5, y + 8, 11, 2, ICON_BLUE);
        }
    }
}
