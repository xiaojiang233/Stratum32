//! PS 1.x texture-address operations use implicit texture stages. The bound
//! resource selects 2D, cube or volume sampling when the draw is submitted.
use super::*;

pub(super) fn paired(first: u32, a: &[u32], second: u32, b: &[u32]) -> bool {
    let arithmetic = |op| matches!(op, 1..=5 | 8 | 9 | 18 | 80 | 88);
    if !arithmetic(first) || !arithmetic(second) || a.is_empty() || b.is_empty() {
        return false;
    }
    let masks = ((a[0] >> 16) & 15, (b[0] >> 16) & 15);
    matches!(masks, (1..=7, 8) | (8, 1..=7)) && reg(a[0]).0 == 0 && reg(b[0]).0 == 0
}

impl Translator {
    fn row(&mut self, stage: u32, a: &mut &[u32]) -> Option<String> {
        if stage >= 4 {
            return None;
        }
        let x = self.source(a)?;
        Some(format!("dot(stageIO[{stage}].xyz,{x}.xyz)"))
    }
    fn rows(&mut self, stage: u32, count: u32) -> Option<()> {
        let op = if count == 1 { 71 } else { 73 };
        if self.pads.len() != count as usize
            || self
                .pads
                .iter()
                .enumerate()
                .any(|(j, &(code, n))| code != op || n + count != stage + j as u32)
        {
            return None;
        }
        self.pads.clear();
        Some(())
    }
    pub(super) fn pad_or_depth(&mut self, op: u32, a: &mut &[u32]) -> Option<()> {
        let dst = take(a)?;
        if !valid(dst) {
            return None;
        }
        if op == 87 {
            if self.v.minor != 4 || reg(dst) != (0, 5) {
                return None;
            }
            self.depth = true;
            self.code
                .push_str("depthOut.x=r[5].y==0.?1.:r[5].x/r[5].y;\n");
            return Some(());
        }
        let (3, n) = reg(dst) else { return None };
        let row = self.row(n, a)?;
        if op == 84 {
            self.rows(n, 1)?;
            self.depth = true;
            writeln!(self.code, "depthOut.x={row}==0.?1.:smRows.x/{row};").ok()?;
        } else {
            let lane = match (op, self.pads.len()) {
                (71 | 73, 0) => "x",
                (73, 1) => "y",
                _ => return None,
            };
            self.pads.push((op, n));
            writeln!(self.code, "smRows.{lane}={row};").ok()?;
        }
        Some(())
    }

    pub(super) fn legacy_texture(&mut self, op: u32, dst: u32, a: &mut &[u32]) -> Option<String> {
        let (ty, n) = reg(dst);
        let ps14 = self.v.minor == 4;
        if n >= if ps14 { 6 } else { 4 } || ty != if ps14 { 0 } else { 3 } {
            return None;
        }
        let tc = format!("stageIO[{n}]");
        if op == 64 {
            return if ps14 {
                self.source(a)
            } else {
                Some(format!("clamp({tc},0.,1.)"))
            };
        }
        if op == 89 && ps14 {
            let x = self.source(a)?;
            let y = self.source(a)?;
            return Some(format!(
                "vec4({x}.xy+mat2(bump[{n}].xy,bump[{n}].zw)*{y}.xy,0.,1.)"
            ));
        }
        let mut luminance = String::new();
        let uv = match op {
            66 if ps14 => self.source(a)?,
            66 => tc,
            67 | 68 => {
                let x = self.source(a)?;
                if op == 68 {
                    luminance = format!("*clamp({x}.z*lum[{n}].x+lum[{n}].y,0.,1.)");
                }
                format!("vec4({tc}.xy+mat2(bump[{n}].xy,bump[{n}].zw)*{x}.xy,0.,1.)")
            }
            69 | 70 => {
                let x = self.source(a)?;
                let lanes = if op == 69 { "wx" } else { "yz" };
                format!("vec4({x}.{lanes},0.,1.)")
            }
            72 => {
                self.rows(n, 1)?;
                let row = self.row(n, a)?;
                format!("vec4(smRows.x,{row},0.,1.)")
            }
            74 | 76 | 77 | 86 => {
                self.rows(n, 2)?;
                let row = self.row(n, a)?;
                let normal = format!("vec3(smRows.xy,{row})");
                if op == 86 {
                    return Some(format!("vec4({normal},1.)"));
                }
                if op == 74 {
                    format!("vec4({normal},1.)")
                } else {
                    let eye = if op == 76 {
                        format!("{}.xyz", self.source(a)?)
                    } else {
                        format!("vec3(stageIO[{}].w,stageIO[{}].w,{tc}.w)", n - 2, n - 1)
                    };
                    format!("vec4(reflect(-{eye},normalize({normal})),1.)")
                }
            }
            82 => self.source(a)?,
            83 => format!("vec4({},0.,0.,1.)", self.row(n, a)?),
            85 => return Some(format!("vec4({})", self.row(n, a)?)),
            _ => return None,
        };
        self.sampler(n)?;
        Some(format!("legacy{n}({uv}){luminance}"))
    }
}
