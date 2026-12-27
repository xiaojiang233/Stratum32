//! Proportional 11px bitmap face. Each row is a binary mask, MSB at the left.
//! The 8-row capitals share a baseline with the 6-row lowercase alphabet.
use crate::gdi::{Painter, Rect};
use font8x8::{UnicodeFonts, BASIC_FONTS, GREEK_FONTS, HIRAGANA_FONTS, LATIN_FONTS};

fn glyph(ch: char) -> ([u8; 8], i32, i32) {
    let (rows, shift) = match ch {
        ' ' => return ([0; 8], 2, 0),
        'A' => ([4, 10, 10, 17, 17, 31, 17, 17], 0),
        'B' => ([30, 17, 17, 30, 17, 17, 17, 30], 0),
        'C' => ([14, 17, 16, 16, 16, 16, 17, 14], 0),
        'D' => ([30, 17, 17, 17, 17, 17, 17, 30], 0),
        'E' => ([31, 16, 16, 30, 16, 16, 16, 31], 0),
        'F' => ([31, 16, 16, 30, 16, 16, 16, 16], 0),
        'G' => ([14, 17, 16, 16, 23, 17, 17, 15], 0),
        'H' => ([17, 17, 17, 31, 17, 17, 17, 17], 0),
        'I' => ([7, 2, 2, 2, 2, 2, 2, 7], 0),
        'J' => ([7, 1, 1, 1, 1, 1, 9, 6], 0),
        'K' => ([17, 18, 20, 24, 20, 18, 17, 17], 0),
        'L' => ([16, 16, 16, 16, 16, 16, 16, 31], 0),
        'M' => ([65, 99, 99, 85, 85, 73, 65, 65], 0),
        'N' => ([33, 49, 49, 41, 37, 35, 35, 33], 0),
        'O' => ([14, 17, 17, 17, 17, 17, 17, 14], 0),
        'P' => ([30, 17, 17, 17, 30, 16, 16, 16], 0),
        'Q' => ([14, 17, 17, 17, 17, 21, 18, 13], 0),
        'R' => ([30, 17, 17, 17, 30, 20, 18, 17], 0),
        'S' => ([15, 16, 16, 14, 1, 1, 17, 14], 0),
        'T' => ([31, 4, 4, 4, 4, 4, 4, 4], 0),
        'U' => ([17, 17, 17, 17, 17, 17, 17, 14], 0),
        'V' => ([17, 17, 17, 17, 10, 10, 4, 4], 0),
        'W' => ([65, 65, 65, 73, 73, 85, 85, 34], 0),
        'X' => ([17, 17, 10, 4, 4, 10, 17, 17], 0),
        'Y' => ([17, 17, 10, 10, 4, 4, 4, 4], 0),
        'Z' => ([31, 1, 2, 4, 4, 8, 16, 31], 0),
        'a' => ([0, 0, 14, 1, 15, 17, 19, 13], 0),
        'b' => ([16, 16, 22, 25, 17, 17, 25, 22], 0),
        'c' => ([0, 0, 7, 8, 8, 8, 8, 7], 0),
        'd' => ([1, 1, 13, 19, 17, 17, 19, 13], 0),
        'e' => ([0, 0, 14, 17, 31, 16, 16, 15], 0),
        'f' => ([3, 4, 14, 4, 4, 4, 4, 4], 0),
        'g' => ([13, 19, 17, 17, 19, 13, 1, 14], 2),
        'h' => ([16, 16, 22, 25, 17, 17, 17, 17], 0),
        'i' => ([1, 0, 1, 1, 1, 1, 1, 1], 0),
        'j' => ([1, 1, 1, 1, 1, 1, 1, 6], 2),
        'k' => ([8, 8, 9, 10, 12, 12, 10, 9], 0),
        'l' => ([1, 1, 1, 1, 1, 1, 1, 1], 0),
        'm' => ([0, 0, 118, 73, 73, 73, 73, 73], 0),
        'n' => ([0, 0, 22, 25, 17, 17, 17, 17], 0),
        'o' => ([0, 0, 14, 17, 17, 17, 17, 14], 0),
        'p' => ([22, 25, 17, 17, 25, 22, 16, 16], 2),
        'q' => ([13, 19, 17, 17, 19, 13, 1, 1], 2),
        'r' => ([0, 0, 11, 12, 8, 8, 8, 8], 0),
        's' => ([0, 0, 7, 8, 6, 1, 1, 14], 0),
        't' => ([0, 4, 14, 4, 4, 4, 4, 3], 0),
        'u' => ([0, 0, 17, 17, 17, 17, 19, 13], 0),
        'v' => ([0, 0, 17, 17, 10, 10, 4, 4], 0),
        'w' => ([0, 0, 65, 65, 73, 85, 85, 34], 0),
        'x' => ([0, 0, 17, 10, 4, 4, 10, 17], 0),
        'y' => ([17, 17, 10, 10, 4, 4, 8, 16], 2),
        'z' => ([0, 0, 15, 1, 2, 4, 8, 15], 0),
        '0' => ([14, 17, 17, 17, 17, 17, 17, 14], 0),
        '1' => ([4, 12, 4, 4, 4, 4, 4, 14], 0),
        '2' => ([14, 17, 1, 2, 4, 8, 16, 31], 0),
        '3' => ([14, 17, 1, 6, 1, 1, 17, 14], 0),
        '4' => ([2, 6, 10, 18, 31, 2, 2, 2], 0),
        '5' => ([31, 16, 16, 30, 1, 1, 17, 14], 0),
        '6' => ([6, 8, 16, 30, 17, 17, 17, 14], 0),
        '7' => ([31, 1, 2, 2, 4, 4, 8, 8], 0),
        '8' => ([14, 17, 17, 14, 17, 17, 17, 14], 0),
        '9' => ([14, 17, 17, 17, 15, 1, 2, 12], 0),
        ':' => ([0, 0, 1, 0, 0, 0, 0, 1], 0),
        '.' => ([0, 0, 0, 0, 0, 0, 0, 1], 0),
        ',' => ([0, 0, 0, 0, 0, 1, 1, 2], 2),
        '-' => ([0, 0, 0, 0, 7, 0, 0, 0], 0),
        '_' => ([0, 0, 0, 0, 0, 0, 0, 31], 1),
        '!' => ([1, 1, 1, 1, 1, 1, 0, 1], 0),
        '?' => ([14, 17, 1, 2, 4, 4, 0, 4], 0),
        '*' => ([0, 4, 21, 14, 21, 4, 0, 0], 0),
        '(' => ([1, 2, 4, 4, 4, 4, 2, 1], 0),
        ')' => ([4, 2, 1, 1, 1, 1, 2, 4], 0),
        '/' => ([1, 1, 2, 2, 4, 4, 8, 8], 0),
        _ => {
            let rows = BASIC_FONTS
                .get(ch)
                .or_else(|| LATIN_FONTS.get(ch))
                .or_else(|| GREEK_FONTS.get(ch))
                .or_else(|| HIRAGANA_FONTS.get(ch))
                .unwrap_or([127, 65, 65, 65, 65, 65, 65, 127]);
            return (rows.map(u8::reverse_bits), 8, 0);
        }
    };
    let width = if ch.is_ascii_digit() {
        5
    } else {
        8 - rows.iter().copied().max().unwrap_or(0u8).leading_zeros() as i32
    };
    (rows, width, shift)
}

pub(crate) fn has_builtin_glyph(ch: char) -> bool {
    matches!(
        ch,
        ' ' | 'A'..='Z'
            | 'a'..='z'
            | '0'..='9'
            | ':'
            | '.'
            | ','
            | '-'
            | '_'
            | '!'
            | '?'
            | '*'
            | '('
            | ')'
            | '/'
    ) || BASIC_FONTS.get(ch).is_some()
        || LATIN_FONTS.get(ch).is_some()
        || GREEK_FONTS.get(ch).is_some()
        || HIRAGANA_FONTS.get(ch).is_some()
}

pub(crate) fn advance(ch: char) -> i32 {
    let (_, width, _) = glyph(ch);
    width + if width < 3 { 2 } else { 1 }
}
pub(crate) fn measure(text: &str) -> i32 {
    text.chars().map(advance).sum()
}

impl Painter<'_> {
    pub(crate) fn label(&mut self, mut x: i32, y: i32, s: &str, c: u32, bold: bool) {
        for ch in s.chars() {
            let (rows, width, shift) = glyph(ch);
            if ch == 'j' {
                self.fill(Rect::xywh(x + 2, y + 1, 1, 1), c);
            }
            for (j, row) in rows.into_iter().enumerate() {
                for col in 0..width {
                    if row & (1 << (width - col - 1)) != 0 {
                        self.fill(
                            Rect::xywh(x + col, y + 1 + j as i32 + shift, 1 + bold as i32, 1),
                            c,
                        );
                    }
                }
            }
            x += advance(ch) + bold as i32;
        }
    }

    pub(crate) fn label_cached(
        &mut self,
        mut x: i32,
        y: i32,
        s: &str,
        c: u32,
        bold: bool,
        cache: &std::collections::BTreeMap<char, (usize, Vec<u8>)>,
    ) {
        for ch in s.chars() {
            if !has_builtin_glyph(ch) {
                if let Some((w, alpha)) = cache.get(&ch) {
                    let h = alpha.len() / (*w).max(1);
                    for row in 0..h {
                        for col in 0..*w {
                            if alpha[row * *w + col] >= 96 {
                                self.fill(
                                    Rect::xywh(x + col as i32, y + row as i32, 1 + bold as i32, 1),
                                    c,
                                );
                            }
                        }
                    }
                    x += *w as i32 + 1 + bold as i32;
                    continue;
                }
            }
            let (rows, width, shift) = glyph(ch);
            if ch == 'j' {
                self.fill(Rect::xywh(x + 2, y + 1, 1, 1), c);
            }
            for (j, row) in rows.into_iter().enumerate() {
                for col in 0..width {
                    if row & (1 << (width - col - 1)) != 0 {
                        self.fill(
                            Rect::xywh(x + col, y + 1 + j as i32 + shift, 1 + bold as i32, 1),
                            c,
                        );
                    }
                }
            }
            x += advance(ch) + bold as i32;
        }
    }
}
