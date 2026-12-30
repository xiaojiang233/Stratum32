//! D3DVERTEXELEMENT9 layouts decoded once at creation. Offsets
//! address guest data only after the draw validates stride and buffer bounds.
use super::*;

#[derive(Default, Clone, Copy)]
pub(super) struct Layout {
    pub position: u32,
    pub transformed: bool,
    pub float4: bool,
    pub color: Option<u32>,
    pub uv: [Option<u32>; 2],
    pub size: u32,
}

pub(super) struct Declaration {
    pub layout: Layout,
    pub sizes: [u32; 16],
    bytes: Vec<u8>,
}

fn parse(m: &Machine, p: u32) -> Option<Declaration> {
    let mut layout = Layout::default();
    let mut seen = std::collections::BTreeSet::new();
    let mut position = false;
    let mut sizes = [0; 16];
    let mut last = 0usize;
    // D3DDECL_END is counted by GetDeclaration but is not a vertex element.
    for i in 0..=64 {
        let e = m.memory.bytes(p.checked_add(8 * i)?, 8).ok()?;
        if e == [255, 0, 0, 0, 17, 0, 0, 0] {
            if !position || sizes[0] == 0 || (layout.transformed && last != 0) {
                return None;
            }
            layout.size = sizes[0];
            return Some(Declaration {
                layout,
                sizes,
                bytes: m.memory.bytes(p, (8 * (i + 1)) as usize).ok()?.to_vec(),
            });
        }
        let offset = u16::from_le_bytes([e[2], e[3]]) as u32;
        let stream = u16::from_le_bytes([e[0], e[1]]) as usize;
        if stream >= 16
            || stream < last
            || e[5] != 0
            || offset & 3 != 0
            || offset < sizes[stream]
            || !seen.insert((e[6], e[7]))
        {
            return None;
        }
        let size = match (e[6], e[7], e[4]) {
            (0, 0, 2 | 3) | (9, 0, 3) if !position => {
                position = true;
                layout.transformed = e[6] == 9;
                layout.float4 = e[4] == 3;
                layout.position = offset;
                if layout.float4 {
                    16
                } else {
                    12
                }
            }
            (10, 0, 4) => {
                layout.color = Some(offset);
                4
            }
            (5, index @ 0..=1, 1) => {
                layout.uv[index as usize] = Some(offset);
                8
            }
            (1..=8 | 10..=11, 0..=15, ty) => element_bytes(ty)?,
            _ => return None,
        };
        last = stream;
        sizes[stream] = offset + size;
        if sizes[stream] > 4096 {
            return None;
        }
    }
    None
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let r = &m.dx.render;
    match n {
        "CreateVertexDeclaration" => {
            if a[2] == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[2], 0)?;
            if r.declarations.len() >= 256 {
                return Ok(0x8007000e);
            }
            let Some(decl) = parse(m, a[1]) else {
                return Ok(INVALID);
            };
            let h = m.give(Declaration9, a[2])?;
            m.dx.render.declarations.insert(h, decl);
        }
        "SetVertexDeclaration" => {
            if a[1] != 0 && !r.declarations.contains_key(&a[1]) {
                return Ok(INVALID);
            }
            d3d9::bind(m, r.declaration, a[1])?;
            m.dx.render.declaration = a[1];
            m.dx.render.fvf = 0;
        }
        "GetVertexDeclaration" => return d3d9::give_ref(m, r.declaration, a[1]),
        "GetDevice" if a[1] != 0 => return d3d::invoke(m, Declaration9, n, a),
        "GetDeclaration" if a[2] != 0 => {
            let decl = &r.declarations[&a[0]];
            let count = decl.bytes.len() as u32 / 8;
            let capacity = m.memory.read_u32(a[2])?;
            m.memory.write_u32(a[2], count)?;
            if a[1] != 0 {
                if capacity < count {
                    return Ok(INVALID);
                }
                m.memory.write(a[1], &decl.bytes)?;
            }
        }
        _ => return Ok(INVALID),
    }
    Ok(0)
}

// For a programmable draw, build one fetch plan from the DCL semantics.
// FVF and declaration data are expanded to float4 like a D3D9 vertex fetch.
#[derive(Clone, Copy, Default)]
pub(super) struct Fetch {
    pub stream: usize,
    offset: usize,
    format: u8,
}
fn element_bytes(ty: u8) -> Option<u32> {
    Some(match ty {
        0..=3 => (ty as u32 + 1) * 4,
        4 | 5 | 6 | 8 | 9 | 11 | 13..=15 => 4,
        7 | 10 | 12 | 16 => 8,
        _ => return None,
    })
}
fn half(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = (h >> 10) & 31;
    let frac = u32::from(h & 1023);
    match exp {
        0 => {
            (if sign == 0 {
                frac as f32
            } else {
                -(frac as f32)
            }) * 2f32.powi(-24)
        }
        31 => f32::from_bits(sign | 0x7f800000 | (frac << 13)),
        _ => f32::from_bits(sign | ((exp as u32 + 112) << 23) | (frac << 13)),
    }
}
impl Fetch {
    pub fn read(self, src: &[u8]) -> [u32; 4] {
        let p = &src[self.offset..];
        let mut v = [0., 0., 0., 1.];
        let ty = self.format;
        let word = || u32::from_le_bytes(p[..4].try_into().unwrap());
        match ty {
            0..=3 => {
                for (dst, chunk) in v.iter_mut().zip(p.as_chunks::<4>().0).take(ty as usize + 1) {
                    *dst = f32::from_le_bytes(*chunk);
                }
            }
            4 | 5 | 8 => {
                for i in 0..4 {
                    v[i] = p[i] as f32 / if ty == 5 { 1. } else { 255. };
                }
                if ty == 4 {
                    v.swap(0, 2)
                }
            }
            6 | 7 | 9..=12 | 15 | 16 => {
                let count = if matches!(ty, 6 | 9 | 11 | 15) { 2 } else { 4 };
                for (dst, c) in v.iter_mut().zip(p.as_chunks::<2>().0).take(count) {
                    let u = u16::from_le_bytes([c[0], c[1]]);
                    *dst = match ty {
                        6 | 7 => u as i16 as f32,
                        9 | 10 => (u as i16 as f32 / 32767.).max(-1.),
                        11 | 12 => u as f32 / 65535.,
                        _ => half(u),
                    };
                }
            }
            13 | 14 => {
                for (i, dst) in v[..3].iter_mut().enumerate() {
                    let x = ((word() >> (10 * i)) & 1023) as i32;
                    *dst = if ty == 13 {
                        x as f32
                    } else {
                        (((x << 22) >> 22) as f32 / 511.).max(-1.)
                    }
                }
            }
            _ => {}
        }
        v.map(f32::to_bits)
    }
}
pub(super) fn fetch_plan(
    decl: Option<&Declaration>,
    fvf: u32,
    layout: Layout,
    inputs: &shader::Signature,
) -> Option<Vec<Fetch>> {
    let mut elements = Vec::new();
    let mut add = |stream: usize, usage, idx, format, offset: u32| {
        elements.push((
            (usage, idx),
            Fetch {
                stream,
                format,
                offset: offset as usize,
            },
        ))
    };
    if let Some(d) = decl {
        for e in d
            .bytes
            .as_chunks::<8>()
            .0
            .iter()
            .take_while(|e| e[0] != 255)
        {
            add(
                e[0] as usize,
                e[6],
                e[7],
                e[4],
                u16::from_le_bytes([e[2], e[3]]) as u32,
            );
        }
    } else {
        add(0, 0, 0, 2, 0);
        if fvf & 0x10 != 0 {
            add(0, 3, 0, 2, 12)
        }
        if fvf & 0x20 != 0 {
            add(0, 4, 0, 0, if fvf & 0x10 != 0 { 24 } else { 12 })
        }
        if let Some(offset) = layout.color {
            add(0, 10, 0, 4, offset)
        }
        if fvf & 0x80 != 0 {
            add(0, 10, 1, 4, layout.uv[0].unwrap_or(layout.size) - 4)
        }
        if let Some(base) = layout.uv[0] {
            for i in 0..(fvf >> 8) & 15 {
                add(0, 5, i as u8, 1, base + i * 8)
            }
        }
    }
    let len = inputs
        .iter()
        .rposition(Option::is_some)
        .map_or(1, |n| n + 1);
    let mut plan = vec![
        Fetch {
            stream: 0,
            format: 255,
            offset: 0
        };
        len
    ];
    for (i, src) in inputs[..len].iter().enumerate() {
        let Some(key) = src else { continue };
        let (_, v) = if key.0 == 255 {
            elements.get(key.1 as usize)?
        } else {
            elements.iter().find(|(k, _)| k == key)?
        };
        let size = decl.map_or(layout.size, |d| d.sizes[v.stream]);
        if v.offset + element_bytes(v.format)? as usize > size as usize {
            return None;
        }
        plan[i] = *v;
    }
    Some(plan)
}
