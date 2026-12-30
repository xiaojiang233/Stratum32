//! Stream-zero D3DVERTEXELEMENT9 layouts decoded once at creation. Offsets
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
    bytes: Vec<u8>,
}

fn parse(m: &Machine, p: u32) -> Option<Declaration> {
    let mut layout = Layout::default();
    let mut seen = std::collections::BTreeSet::new();
    let mut position = false;
    // D3DDECL_END is counted by GetDeclaration but is not a vertex element.
    for i in 0..=64 {
        let e = m.memory.bytes(p.checked_add(8 * i)?, 8).ok()?;
        if e == [255, 0, 0, 0, 17, 0, 0, 0] {
            if !position {
                return None;
            }
            return Some(Declaration {
                layout,
                bytes: m.memory.bytes(p, (8 * (i + 1)) as usize).ok()?.to_vec(),
            });
        }
        let offset = u16::from_le_bytes([e[2], e[3]]) as u32;
        if e[..2] != [0, 0]
            || e[5] != 0
            || offset & 3 != 0
            || offset < layout.size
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
            // Unused attributes can be interleaved. A shader reading an
            // unsupported semantic is rejected by the shader translator.
            (3 | 6 | 7, 0, 2) => 12,
            (10, 1, 4) => 4,
            _ => return None,
        };
        layout.size = offset + size;
        if layout.size > 4096 {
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
