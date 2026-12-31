//! Guest shader objects and typed register banks. Translation is performed
//! once at creation. The original bytecode is kept for GetFunction.
mod translate;
use super::*;
use translate::translate;

const BANK_SIZE: [usize; 6] = [256, 224, 16, 16, 16, 16];
pub(super) type Signature = [Option<(u8, u8)>; 16];

struct Shader {
    tokens: Vec<u32>,
    body: String,
    inputs: Signature,
    samplers: u32,
    // Two bits per sampler. Zero is 2D, one is cube, two is volume.
    dimensions: u32,
}

#[derive(Default)]
pub(super) struct Shaders {
    objects: BTreeMap<u32, Shader>,
    pub bound: [u32; 2],
    constants: [Vec<u32>; 6],
}
impl Shaders {
    pub(super) fn inputs(&self) -> Option<&Signature> {
        self.objects.get(&self.bound[0]).map(|s| &s.inputs)
    }
    pub(super) fn samplers(&self) -> u32 {
        self.bound
            .iter()
            .filter_map(|id| self.objects.get(id))
            .fold(0, |x, s| x | s.samplers)
    }
    pub(super) fn legacy_pixel(&self) -> bool {
        self.objects
            .get(&self.bound[1])
            .is_some_and(|s| s.tokens[0] >> 8 == 0xffff01)
    }
    pub(super) fn dimensions(&self, stage: usize) -> u32 {
        self.objects
            .get(&self.bound[stage])
            .map_or(0, |s| s.dimensions)
    }
    pub fn remove(&mut self, h: u32) {
        self.objects.remove(&h);
    }
    pub fn reset(&mut self, commands: &mut Vec<u32>, enabled: bool) {
        if enabled && (self.bound != [0; 2] || self.constants.iter().any(|c| !c.is_empty())) {
            commands.push(12);
        }
        self.bound = [0; 2];
        self.constants = Default::default();
    }
}

pub(super) fn invoke(m: &mut Machine, kind: Interface, n: &str, a: &[u32]) -> Result<u32> {
    if kind != Device9 {
        if n == "GetDevice" {
            return d3d::invoke(m, kind, n, a);
        }
        if n != "GetFunction" || a[2] == 0 {
            return Ok(INVALID);
        }
        let bytes = m.memory.read_u32(a[2])?;
        let shader = &m.dx.render.shaders.objects[&a[0]];
        let needed = shader.tokens.len() as u32 * 4;
        m.memory.write_u32(a[2], needed)?;
        if a[1] != 0 {
            if bytes < needed {
                return Ok(INVALID);
            }
            let dst = m.memory.bytes_mut(a[1], needed as usize)?;
            for (word, chunk) in shader
                .tokens
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                chunk.copy_from_slice(&word.to_le_bytes());
            }
        }
        return Ok(0);
    }
    let stage = usize::from(n.contains("Pixel"));
    let interface = [VertexShader9, PixelShader9][stage];
    let old = m.dx.render.shaders.bound[stage];
    match n {
        "CreateVertexShader" | "CreatePixelShader" => {
            if a[2] == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[2], 0)?;
            if m.dx.render.shaders.objects.len() >= 4096 {
                return Ok(0x8007000e);
            }
            let Some(shader) = translate(m, a[1], stage) else {
                return Ok(INVALID);
            };
            let h = m.give(interface, a[2])?;
            m.dx.render.shaders.objects.insert(h, shader);
        }
        "GetVertexShader" | "GetPixelShader" => return d3d9::give_ref(m, old, a[1]),
        "SetVertexShader" | "SetPixelShader" => {
            let h = a[1];
            if h == old {
                return Ok(0);
            }
            if h != 0 && !m.dx.objects.get(&h).is_some_and(|o| o.kind == interface) {
                return Ok(INVALID);
            }
            d3d9::bind(m, old, h)?;
            let r = &mut m.dx.render;
            r.shaders.bound[stage] = h;
            if r.enabled {
                r.batch = None;
                let body = r
                    .shaders
                    .objects
                    .get(&h)
                    .map_or(&[][..], |s| s.body.as_bytes());
                r.commands.extend([
                    10,
                    stage as u32,
                    body.len() as u32,
                    r.shaders.dimensions(stage),
                ]);
                for chunk in body.chunks(4) {
                    let mut word = [0; 4];
                    word[..chunk.len()].copy_from_slice(chunk);
                    r.commands.push(u32::from_le_bytes(word));
                }
            }
        }
        _ if n.contains("ShaderConstant") => {
            let kind = match n.as_bytes().last() {
                Some(b'F') => 0,
                Some(b'I') => 1,
                Some(b'B') => 2,
                _ => return Ok(INVALID),
            };
            let index = kind * 2 + stage;
            let width = if kind == 2 { 1 } else { 4 };
            let Some(end) = a[1].checked_add(a[3]) else {
                return Ok(INVALID);
            };
            if end as usize > BANK_SIZE[index] || a[2] == 0 {
                return Ok(INVALID);
            }
            let r = &mut m.dx.render;
            let bank = &mut r.shaders.constants[index];
            bank.resize(BANK_SIZE[index] * width, 0);
            let values = &mut bank[a[1] as usize * width..end as usize * width];
            if n.starts_with("Get") {
                let dst = m.memory.bytes_mut(a[2], values.len() * 4)?;
                for (word, chunk) in values.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
                    chunk.copy_from_slice(&word.to_le_bytes());
                }
            } else {
                let src = m.memory.bytes(a[2], values.len() * 4)?;
                for (word, chunk) in values.iter_mut().zip(src.as_chunks::<4>().0.iter()) {
                    *word = u32::from_le_bytes(*chunk);
                }
                if r.enabled {
                    r.batch = None;
                    r.commands.extend([11, index as u32, a[1], a[3]]);
                    r.commands.extend_from_slice(values);
                }
            }
        }
        _ => return Ok(0x8876086a),
    }
    Ok(0)
}
