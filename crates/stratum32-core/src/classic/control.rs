use super::{
    font::{advance, measure},
    theme::*,
    Hit,
};
use crate::gdi::{Painter, Rect};
use Edge::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Button,
    Static,
    Edit,
    Scroll,
    ListBox,
    ComboBox,
    Progress,
    TrackBar,
    TreeView,
    ListView,
    StatusBar,
    ToolBar,
}
use Kind::*;

pub(crate) struct Control {
    pub handle: u32,
    pub parent: u32,
    pub id: u32,
    pub style: u32,
    pub kind: Kind,
    pub rect: Rect,
    pub text: String,
    pub checked: bool,
    pub caret: usize,
    pub anchor: usize,
    pub pos: i32,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub items: Vec<String>,
    pub selected: i32,
    pub dropped: bool,
    pub selection_height: i32,
    pub item_height: i32,
    pub top_index: usize,
    pub row_heights: Vec<u8>,
    pub proc: u32,
    pub class_atom: Option<u32>,
    pub destroying: bool,
    pub longs: std::collections::BTreeMap<i32, u32>,
    pub invalid: Option<Rect>,
}
impl Control {
    // For dropdowns the creation and MoveWindow height includes the list.
    // The closed window and the list occupy different portions of that extent.
    pub fn window_rect(&self) -> Rect {
        if self.kind == ComboBox && self.style & 3 != 1 {
            Rect::xywh(
                self.rect.left,
                self.rect.top,
                self.rect.w(),
                self.rect.h().min(self.selection_height + 6),
            )
        } else {
            self.rect
        }
    }
    pub fn variable_rows(&self) -> bool {
        self.kind == ListBox && self.style & 0x20 != 0 // LBS_OWNERDRAWVARIABLE
    }
    pub fn row_height(&self, i: usize) -> i32 {
        match self.row_heights.get(i).copied().unwrap_or(0) {
            0 => self.item_height,
            h => i32::from(h),
        }
    }
    pub fn row_offset(&self, index: usize) -> i32 {
        let (first, end) = (index.min(self.top_index), index.max(self.top_index));
        let pixels = if self.row_heights.is_empty() {
            ((end - first) as i32).saturating_mul(self.item_height)
        } else {
            (first..end).fold(0i32, |y, i| y.saturating_add(self.row_height(i)))
        };
        if index < self.top_index {
            -pixels
        } else {
            pixels
        }
    }
    // Keep a full last page visible when the requested top row is too far down.
    pub fn set_top_index(&mut self, requested: usize) {
        if self.row_heights.is_empty() {
            let rows = (self.rect.h() / self.item_height).max(1) as usize;
            self.top_index = requested.min(self.items.len().saturating_sub(rows));
            return;
        }
        let mut remaining = self.rect.h();
        let mut last_page = self.items.len();
        while requested != 0 && last_page > 0 {
            let height = self.row_height(last_page - 1);
            if remaining < height {
                break;
            }
            remaining -= height;
            last_page -= 1;
        }
        self.top_index = requested
            .min(last_page)
            .min(self.items.len().saturating_sub(1));
    }
    pub fn row_at(&self, mut y: i32) -> Option<usize> {
        if y < 0 {
            return None;
        }
        if self.row_heights.is_empty() {
            let index = self.top_index + (y / self.item_height) as usize;
            return (index < self.items.len()).then_some(index);
        }
        for i in self.top_index..self.items.len() {
            y -= self.row_height(i);
            if y < 0 {
                return Some(i);
            }
        }
        None
    }
    pub fn drop_height(&self) -> i32 {
        (self.items.len().min(116) as i32 * self.item_height + 4).min(116)
    }
    // The two endpoints can be set in separate messages and temporarily
    // cross. Neither an empty range nor the full i32 range may panic the host.
    pub fn set_position(&mut self, value: i32) {
        self.pos = value.clamp(self.min, self.max.max(self.min));
    }
    pub fn set_track_x(&mut self, x: i32) {
        let travel = i64::from((self.rect.w() - 12).max(1));
        let offset = (i64::from(x) - 6).clamp(0, travel);
        let range = (i64::from(self.max) - i64::from(self.min)).max(0);
        self.pos = (i64::from(self.min) + offset * range / travel) as i32;
    }
    pub fn visible(&self) -> bool {
        self.style & 0x10000000 != 0
    }
    pub fn disabled(&self) -> bool {
        self.style & 0x08000000 != 0
    }
    pub fn group(&self) -> bool {
        self.kind == Button && self.style & 15 == 7
    }
    pub fn radio(&self) -> bool {
        self.kind == Button && matches!(self.style & 15, 4 | 9)
    }
    // STATIC defaults to HTTRANSPARENT. A subclass used for owner drawing
    // does not by itself turn a decorative frame into a mouse target.
    pub fn mouse_transparent(&self) -> bool {
        self.kind == Static && self.class_atom.is_none() && self.style & 0x100 == 0
        // SS_NOTIFY
    }

    pub fn interactive(&self) -> bool {
        self.visible()
            && !self.disabled()
            && self.kind != Static
            && self.kind != Progress
            && !self.group()
    }
    pub fn display_text(&self) -> String {
        if self.kind == Edit && self.style & 32 != 0 {
            "*".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        }
    }
    pub fn select(&mut self, start: usize, end: usize) {
        let len = self.text.chars().count();
        self.anchor = start.min(len);
        self.caret = end.min(len);
    }
    pub fn replace(&mut self, text: &str) {
        if self.style & 0x800 != 0 {
            return;
        }
        let mut chars: Vec<char> = self.text.chars().collect();
        let at = self.caret.min(self.anchor);
        if chars.len().saturating_sub(self.caret.abs_diff(self.anchor)) + text.chars().count()
            > 4096
        {
            return;
        }
        chars.splice(at..self.caret.max(self.anchor), text.chars());
        self.text = chars.into_iter().collect();
        self.caret = at + text.chars().count();
        self.anchor = self.caret;
    }
    fn text_origin(&self, s: &str) -> i32 {
        let before: i32 = s.chars().take(self.caret).map(advance).sum();
        4 - (before + 9 - self.rect.w()).max(0)
    }
    pub fn char_at(&self, x: i32) -> usize {
        let s = self.display_text();
        let mut pos = self.text_origin(&s);
        for (i, ch) in s.chars().enumerate() {
            let w = advance(ch);
            if x < pos + w / 2 {
                return i;
            }
            pos += w;
        }
        s.chars().count()
    }
    pub fn vertical(&self) -> bool {
        self.style & 1 != 0
    }
    pub fn scroll_geometry(&self) -> (i32, i32, i32) {
        let (w, h) = (self.rect.w(), self.rect.h());
        let (len, thick) = if self.vertical() { (h, w) } else { (w, h) };
        // Leave room for thumb travel on short bars.
        let button = thick.min((len / 4).max(1)).min(SCROLL_SIZE);
        let range = (self.max - self.min).max(1);
        let travel = (len - 3 * button).max(0);
        let thumb = button + ((self.pos - self.min) as i64 * travel as i64 / range as i64) as i32;
        (button, thumb, travel)
    }
    pub fn scroll_part(&self, offset: i32) -> u8 {
        let (b, t, travel) = self.scroll_geometry();
        if offset < b {
            0
        } else if offset >= travel + 2 * b {
            1
        } else if offset < t {
            2
        } else if offset < t + b {
            5
        } else {
            3
        }
    }
    fn draw_scroll(&self, p: &mut Painter, r: Rect, part: Option<u8>, focus: bool) {
        let vertical = self.vertical();
        let (b, thumb, _) = self.scroll_geometry();
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                p.bar(x, y, 1, 1, if (x + y) % 2 == 0 { WHITE } else { FACE });
            }
        }
        for i in 0..2 {
            let btn = if vertical {
                Rect::xywh(r.left, if i == 0 { r.top } else { r.bottom - b }, r.w(), b)
            } else {
                Rect::xywh(if i == 0 { r.left } else { r.right - b }, r.top, b, r.h())
            };
            let down = part == Some(i);
            p.fill(btn, FACE);
            p.draw_edge(btn, if down { Pressed } else { Raised });
            let (cx, cy) = (
                btn.left + btn.w() / 2 + down as i32,
                btn.top + btn.h() / 2 + down as i32,
            );
            let color = if self.disabled() { SHADOW } else { BLACK };
            for j in 0..4 {
                let off = if i == 0 { j - 2 } else { 1 - j };
                if vertical {
                    p.bar(cx - j, cy + off, 1 + 2 * j, 1, color);
                } else {
                    p.bar(cx + off, cy - j, 1, 1 + 2 * j, color);
                }
            }
        }
        if !self.disabled() {
            let block = if vertical {
                Rect::xywh(r.left, r.top + thumb, r.w(), b)
            } else {
                Rect::xywh(r.left + thumb, r.top, b, r.h())
            };
            p.fill(block, FACE);
            p.draw_edge(block, if part == Some(5) { Pressed } else { Raised });
            if focus {
                p.dotted(block.inset(3));
            }
        }
    }
    pub fn draw(
        &self,
        p: &mut Painter,
        r: Rect,
        index: usize,
        down: Hit,
        focus: bool,
        blink: bool,
    ) {
        let part = match down {
            Hit::Child(i, n) if i == index => Some(n),
            _ => None,
        };
        let pressed = part.is_some();
        let disabled = self.disabled();
        let multiline = self.kind == Edit && self.style & 0x0004 != 0;
        let y = if multiline {
            r.top + 4
        } else {
            r.top + (r.h() - 11) / 2
        };
        let label = self.text.replace('&', "");
        if self.kind == Static || (self.kind == Button && !self.group()) {
            p.fill(r, FACE);
        }
        match self.kind {
            Static => {
                let sunken = self.style & 0x1000 != 0;
                let pad = if sunken { 4 } else { 0 };
                if sunken {
                    p.draw_edge(r, Sunken);
                }
                let x = match self.style & 31 {
                    1 => r.left + (r.w() - measure(&label)) / 2,
                    2 => r.right - measure(&label) - pad,
                    _ => r.left + pad,
                };
                p.caption_text(
                    x,
                    if sunken || self.style & 0x200 != 0 {
                        y
                    } else {
                        r.top
                    },
                    &label,
                    disabled,
                );
            }
            Edit => {
                p.fill(
                    r,
                    if disabled || self.style & 0x800 != 0 {
                        FACE
                    } else {
                        WHITE
                    },
                );
                p.draw_edge(r, Sunken);
                let s = self.display_text();
                let mut x = if multiline {
                    r.left + 4
                } else {
                    r.left + self.text_origin(&s)
                };
                let mut cy = y;
                let range = self.caret.min(self.anchor)..self.caret.max(self.anchor);
                let mut insertion = (x, cy);
                p.clipped(r.inset(3), |p| {
                    for (idx, ch) in s.chars().enumerate() {
                        if multiline && (ch == '\n' || x + advance(ch) > r.right - 4) {
                            x = r.left + 4;
                            cy += 14;
                            if ch == '\n' {
                                if idx < self.caret {
                                    insertion = (x, cy);
                                }
                                continue;
                            }
                        }
                        if ch == '\r' {
                            continue;
                        }
                        let sel = focus && range.contains(&idx);
                        let w = advance(ch);
                        if sel {
                            p.bar(x, cy - 1, w, 14, ACTIVE);
                        }
                        if sel {
                            p.label(x, cy, &ch.to_string(), WHITE, false);
                        } else {
                            p.caption_text(x, cy, &ch.to_string(), disabled);
                        }
                        x += w;
                        if idx < self.caret {
                            insertion = (x, cy);
                        }
                    }
                    if focus && blink && range.is_empty() {
                        p.bar(insertion.0, insertion.1 - 1, 1, 14, BLACK);
                    }
                });
            }
            Scroll => self.draw_scroll(p, r, part, focus),
            ListBox => {
                p.fill(r, if disabled { FACE } else { WHITE });
                p.draw_edge(r, Sunken);
                let inner = r.inset(2);
                p.clipped(inner, |p| {
                    let mut ry = inner.top;
                    for (idx, item) in self.items.iter().enumerate().skip(self.top_index) {
                        if ry >= inner.bottom {
                            break;
                        }
                        let sel = self.selected == idx as i32;
                        if sel {
                            p.fill(
                                Rect::xywh(inner.left, ry, inner.w(), self.row_height(idx)),
                                ACTIVE,
                            );
                        }
                        p.label(
                            inner.left + 3,
                            ry + 2,
                            item,
                            if sel {
                                WHITE
                            } else if disabled {
                                SHADOW
                            } else {
                                BLACK
                            },
                            false,
                        );
                        ry += self.row_height(idx);
                    }
                });
            }
            ComboBox => {
                let row_h = self.window_rect().h();
                let box_r = Rect::xywh(r.left, r.top, r.w(), row_h);
                p.fill(box_r, if disabled { FACE } else { WHITE });
                p.draw_edge(box_r, Sunken);
                let btn = Rect::xywh(box_r.right - 17, box_r.top + 2, 15, (row_h - 4).max(1));
                p.fill(btn, FACE);
                p.draw_edge(btn, if self.dropped { Pressed } else { Raised });
                let (cx, cy) = (btn.left + btn.w() / 2, btn.top + btn.h() / 2);
                let col = if disabled { SHADOW } else { BLACK };
                for j in 0..3 {
                    p.bar(cx - (2 - j), cy - 1 + j, 1 + 2 * (2 - j), 1, col);
                }
                let shown = if self.selected >= 0 {
                    self.items
                        .get(self.selected as usize)
                        .map_or(self.text.as_str(), String::as_str)
                } else {
                    self.text.as_str()
                };
                p.clipped(
                    Rect::new(
                        box_r.left + 3,
                        box_r.top + 2,
                        btn.left - 1,
                        box_r.bottom - 2,
                    ),
                    |p| {
                        p.caption_text(
                            box_r.left + 4,
                            box_r.top + (row_h - 11) / 2,
                            shown,
                            disabled,
                        );
                    },
                );
                if self.dropped && !self.items.is_empty() {
                    let drop_h = self.drop_height();
                    let list = Rect::xywh(r.left, box_r.bottom, r.w(), drop_h);
                    p.fill(list, WHITE);
                    p.rim(list, BLACK, BLACK);
                    let inner = list.inset(1);
                    for (idx, item) in self.items.iter().enumerate() {
                        let ry = inner.top + idx as i32 * self.item_height;
                        if ry >= inner.bottom {
                            break;
                        }
                        let sel = self.selected == idx as i32;
                        if sel {
                            p.fill(
                                Rect::xywh(inner.left, ry, inner.w(), self.item_height),
                                ACTIVE,
                            );
                        }
                        p.label(
                            inner.left + 3,
                            ry + 2,
                            item,
                            if sel { WHITE } else { BLACK },
                            false,
                        );
                    }
                }
            }
            Progress => {
                p.fill(r, FACE);
                p.draw_edge(r, Sunken);
                let inner = r.inset(2);
                let range = (i64::from(self.max) - i64::from(self.min)).max(1);
                let frac = (i64::from(self.pos) - i64::from(self.min)).clamp(0, range) as f32
                    / range as f32;
                let fill_w = (inner.w() as f32 * frac) as i32;
                let mut x = inner.left;
                while x + 6 <= inner.left + fill_w {
                    p.fill(Rect::xywh(x, inner.top, 6, inner.h()), ACTIVE);
                    x += 8;
                }
                if x < inner.left + fill_w {
                    p.fill(
                        Rect::xywh(x, inner.top, inner.left + fill_w - x, inner.h()),
                        ACTIVE,
                    );
                }
            }
            TrackBar => {
                p.fill(r, FACE);
                let range = (i64::from(self.max) - i64::from(self.min)).max(1);
                let mid_y = r.top + r.h() / 2;
                let track = Rect::xywh(r.left + 6, mid_y - 2, (r.w() - 12).max(1), 4);
                p.draw_edge(track, Sunken);
                let travel = (track.w() - 9).max(0);
                let tx = track.left
                    + ((i64::from(self.pos) - i64::from(self.min)).clamp(0, range) * travel as i64
                        / range) as i32;
                let thumb = Rect::xywh(tx, r.top + 3, 9, (r.h() - 6).max(6));
                p.fill(thumb, FACE);
                p.draw_edge(thumb, Raised);
                if focus {
                    p.dotted(r.inset(1));
                }
            }
            TreeView | ListView => {
                p.fill(r, if disabled { FACE } else { WHITE });
                p.draw_edge(r, Sunken);
                let inner = r.inset(2);
                p.clipped(inner, |p| {
                    for (idx, item) in self.items.iter().enumerate() {
                        let ry = inner.top + idx as i32 * 16;
                        if ry >= inner.bottom {
                            break;
                        }
                        let sel = self.selected == idx as i32;
                        if sel {
                            p.fill(Rect::xywh(inner.left, ry, inner.w(), 15), ACTIVE);
                        }
                        let pad = if self.kind == TreeView { 14 } else { 4 };
                        if self.kind == TreeView {
                            p.draw_edge(Rect::xywh(inner.left + 3, ry + 3, 9, 9), Raised);
                        }
                        p.label(
                            inner.left + pad,
                            ry + 2,
                            item,
                            if sel {
                                WHITE
                            } else if disabled {
                                SHADOW
                            } else {
                                BLACK
                            },
                            false,
                        );
                    }
                });
            }
            StatusBar => {
                p.fill(r, FACE);
                p.bar(r.left, r.top, r.w(), 1, LIGHT);
                let pane = r.inset(2);
                p.draw_edge(pane, Sunken);
                p.clipped(pane.inset(2), |p| {
                    p.caption_text(
                        pane.left + 4,
                        pane.top + (pane.h() - 11) / 2,
                        &label,
                        disabled,
                    );
                });
            }
            ToolBar => {
                p.fill(r, FACE);
                p.bar(r.left, r.bottom - 1, r.w(), 1, SHADOW);
                let mut x = r.left + 4;
                p.clipped(r.inset(1), |p| {
                    for item in &self.items {
                        let w = (measure(item) + 12).max(22);
                        let br = Rect::xywh(x, r.top + 2, w, (r.h() - 4).max(1));
                        p.draw_edge(br, Raised);
                        p.caption_text(br.left + 6, br.top + (br.h() - 11) / 2, item, disabled);
                        x += w + 2;
                    }
                });
            }
            Button => match self.style & 15 {
                7 => {
                    let border = Rect::new(r.left, r.top + 5, r.right - 1, r.bottom - 1);
                    p.rim(border.offset(1, 1), WHITE, WHITE);
                    p.rim(border, SHADOW, SHADOW);
                    p.bar(r.left + 8, r.top, measure(&label) + 6, 12, FACE);
                    p.caption_text(r.left + 11, r.top, &label, disabled);
                }
                n @ (2..=6 | 9) => {
                    let radio = matches!(n, 4 | 9);
                    let size = if radio { 12 } else { 13 };
                    let check = Rect::xywh(r.left, r.top + (r.h() - size) / 2, size, size);
                    let bg = if disabled || pressed { FACE } else { WHITE };
                    if radio {
                        for dy in 0..12 {
                            for dx in 0..12 {
                                let a = dx * 2 - 11;
                                let b = dy * 2 - 11;
                                let d = a * a + b * b;
                                let c = match d {
                                    0..=16 if self.checked => {
                                        if disabled {
                                            SHADOW
                                        } else {
                                            BLACK
                                        }
                                    }
                                    0..=66 => bg,
                                    67..=104 => {
                                        if a + b < 0 {
                                            DARK
                                        } else {
                                            LIGHT
                                        }
                                    }
                                    105..=146 => {
                                        if a + b < 0 {
                                            SHADOW
                                        } else {
                                            WHITE
                                        }
                                    }
                                    _ => continue,
                                };
                                p.bar(check.left + dx, check.top + dy, 1, 1, c);
                            }
                        }
                    } else {
                        p.fill(check, bg);
                        p.draw_edge(check, Sunken);
                        if self.checked {
                            for (i, dy) in [5, 6, 7, 6, 5, 4, 3].into_iter().enumerate() {
                                p.bar(
                                    check.left + 3 + i as i32,
                                    check.top + dy,
                                    1,
                                    3,
                                    if disabled { SHADOW } else { BLACK },
                                );
                            }
                        }
                    }
                    p.caption_text(r.left + 17, y, &label, disabled);
                    if focus {
                        p.dotted(Rect::xywh(r.left + 15, y - 2, measure(&label) + 4, 15));
                    }
                }
                n => p.push_button(r, &label, n == 1, pressed, focus, disabled),
            },
        }
    }
}
