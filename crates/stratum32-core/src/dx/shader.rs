//! Bounded Shader Model 2 translator. The guest contributes numeric tokens,
//! never source text. Reject unsupported instructions at Create*Shader time.
use super::*;
use std::fmt::Write;

const LIMIT: usize = 1024;
const MAX_REGS: [usize; 2] = [256, 32];

struct Shader {
    tokens: Vec<u32>,
    body: String,
}

#[derive(Default)]
pub(super) struct Shaders {
    objects: BTreeMap<u32, Shader>,
    pub bound: [u32; 2],
    constants: [Vec<u32>; 2],
}
impl Shaders {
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

fn reg(t: u32) -> (u32, u32) {
    (((t >> 28) & 7) | ((t >> 8) & 24), t & 0x7ff)
}

fn lanes(bits: u32) -> String {
    (0..4)
        .filter(|i| bits & (1 << i) != 0)
        .map(|i| b"xyzw"[i] as char)
        .collect()
}

struct Translator {
    pixel: bool,
    inputs: BTreeMap<u32, &'static str>,
    defs: BTreeMap<u32, String>,
    output: u32,
    body: String,
}

impl Translator {
    fn constant(&self, n: u32) -> Option<String> {
        if n as usize >= MAX_REGS[self.pixel as usize] {
            return None;
        }
        Some(self.defs.get(&n).cloned().unwrap_or_else(|| {
            let bank = if self.pixel { "pc" } else { "vc" };
            format!("{bank}[{n}]")
        }))
    }

    fn source(&self, t: u32) -> Option<String> {
        if t & 0x8000_e000 != 0x8000_0000 {
            return None;
        }
        let base = match (reg(t), self.pixel) {
            ((0, n @ 0..=11), _) => format!("r[{n}]"),
            ((1, 0), true) => "diffuse".into(),
            ((1, n), false) => (*self.inputs.get(&n)?).into(),
            ((2, n), _) => self.constant(n)?,
            ((3, 0), true) => "vec4(tex,0.,1.)".into(),
            ((3, 1), true) => "vec4(tex1,0.,1.)".into(),
            _ => return None,
        };
        let swizzle: String = (0..4)
            .map(|i| b"xyzw"[((t >> (16 + i * 2)) & 3) as usize] as char)
            .collect();
        let src = format!("{base}.{swizzle}");
        Some(match (t >> 24) & 15 {
            0 => src,
            1 => format!("(-{src})"),
            11 => format!("abs({src})"),
            12 => format!("(-abs({src}))"),
            _ => return None,
        })
    }

    fn instruction(&mut self, op: u32, args: &[u32]) -> Option<()> {
        if op == 0 && args.is_empty() {
            return Some(());
        }
        if op == 31 {
            // dcl
            let &[usage, dest] = args else {
                return None;
            };
            if usage >> 31 == 0 || dest & 0x8000_e000 != 0x8000_0000 {
                return None;
            }
            return match (self.pixel, reg(dest)) {
                (false, (1, n @ 0..=15)) => {
                    let name = match (usage & 31, (usage >> 16) & 15) {
                        (0, 0) => "clip",
                        (10, 0) => "bgra.bgra",
                        (5, 0) => "vec4(uv,0.,1.)",
                        (5, 1) => "vec4(uv1,0.,1.)",
                        _ => return None,
                    };
                    self.inputs.insert(n, name);
                    Some(())
                }
                (true, (1, 0) | (3, 0..=1)) => Some(()),
                (true, (10, 0..=1)) if (usage >> 27) & 15 == 2 => Some(()),
                _ => None,
            };
        }
        if op == 81 {
            // def
            let &[dest, x, y, z, w] = args else {
                return None;
            };
            let (2, n) = reg(dest) else {
                return None;
            };
            self.constant(n)?;
            if dest >> 31 == 0 || dest & 0x000f_e000 != 0x000f_0000 {
                return None;
            }
            self.defs
                .insert(n, format!("uintBitsToFloat(uvec4({x}u,{y}u,{z}u,{w}u))"));
            return Some(());
        }
        let count = match op {
            1 | 6 | 7 | 14 | 15 | 19 | 35 | 36 => 1,
            2 | 3 | 5 | 8..=13 | 20 | 32 | 66 => 2,
            4 | 18 => 3,
            _ => return None,
        };
        if args.len() != count + 1 {
            return None;
        }
        let dst = args[0];
        if dst & 0x8fe0_e000 != 0x8000_0000 {
            return None;
        }
        let mask = (dst >> 16) & 15;
        if mask == 0 {
            return None;
        }
        let name = match (self.pixel, reg(dst)) {
            (_, (0, n @ 0..=11)) => format!("r[{n}]"),
            (true, (8, 0)) | (false, (4, 0)) => {
                self.output |= mask;
                "result".into()
            }
            (false, (5, 0)) => "col".into(),
            (false, (6, 0)) => "coord".into(),
            (false, (6, 1)) => "coord1".into(),
            _ => return None,
        };
        let a = self.source(args[1])?;
        let b = if count >= 2 && op != 66 {
            self.source(args[2])?
        } else {
            String::new()
        };
        let c = if count == 3 {
            self.source(args[3])?
        } else {
            String::new()
        };
        let mut expr = match op {
            1 => a,
            2 => format!("{a}+{b}"),
            3 => format!("{a}-{b}"),
            4 => format!("{a}*{b}+{c}"),
            5 => format!("{a}*{b}"),
            6 => format!("vec4(1./{a}.x)"),
            7 => format!("vec4(inversesqrt(abs({a}.x)))"),
            8 => format!("vec4(dot({a}.xyz,{b}.xyz))"),
            9 => format!("vec4(dot({a},{b}))"),
            10 => format!("min({a},{b})"),
            11 => format!("max({a},{b})"),
            12 => format!("vec4(lessThan({a},{b}))"),
            13 => format!("vec4(greaterThanEqual({a},{b}))"),
            14 => format!("vec4(exp2({a}.x))"),
            15 => format!("vec4(log2(abs({a}.x)))"),
            18 => format!("mix({c},{b},{a})"),
            19 => format!("fract({a})"),
            20 if !self.pixel && args[2] & 0xffff_f800 == 0xa0e4_0000 => {
                let n = reg(args[2]).1;
                let rows = (n..n + 4)
                    .map(|i| Some(format!("dot({a},{})", self.constant(i)?)))
                    .collect::<Option<Vec<_>>>()?;
                format!("vec4({})", rows.join(","))
            }
            32 => format!("vec4(pow(abs({a}.x),{b}.x))"),
            35 => format!("abs({a})"),
            36 if mask & 8 == 0 => format!("vec4(normalize({a}.xyz),0.)"),
            66 if self.pixel && args[2] & 0x8f00_e000 == 0x8000_0000 => {
                let sampler = match reg(args[2]) {
                    (10, 0) => "image",
                    (10, 1) => "image1",
                    _ => return None,
                };
                format!("texture({sampler},{a}.xy)")
            }
            _ => return None,
        };
        if dst & (1 << 20) != 0 {
            expr = format!("clamp({expr},0.,1.)");
        }
        let mask = lanes(mask);
        writeln!(self.body, "{name}.{mask}=({expr}).{mask};").ok()?;
        Some(())
    }
}

fn translate(m: &Machine, p: u32, stage: usize) -> Option<Shader> {
    let read = |idx: usize| m.memory.read_u32(p.checked_add(4 * idx as u32)?).ok();
    let version = read(0)?;
    if version != [0xfffe_0200, 0xffff_0200][stage] {
        return None;
    }
    let mut t = Translator {
        pixel: stage == 1,
        inputs: BTreeMap::new(),
        defs: BTreeMap::new(),
        output: 0,
        body: String::new(),
    };
    let mut tokens = vec![version];
    while tokens.len() < LIMIT {
        let token = read(tokens.len())?;
        tokens.push(token);
        if token == 0xffff {
            if t.output != 15 {
                return None;
            }
            return Some(Shader {
                tokens,
                body: t.body,
            });
        }
        let op = token & 0xffff;
        let comment = op == 0xfffe;
        if !comment && token & 0xf0ff_0000 != 0 {
            return None;
        }
        let n = if comment {
            (token >> 16) & 0x7fff
        } else {
            (token >> 24) & 15
        } as usize;
        let start = tokens.len();
        if start + n >= LIMIT {
            return None;
        }
        for i in start..start + n {
            tokens.push(read(i)?);
        }
        if !comment {
            t.instruction(op, &tokens[start..])?;
        }
    }
    None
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
            if m.dx.render.shaders.objects.len() >= 256 {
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
                r.commands.extend([10, stage as u32, body.len() as u32]);
                for chunk in body.chunks(4) {
                    let mut word = [0; 4];
                    word[..chunk.len()].copy_from_slice(chunk);
                    r.commands.push(u32::from_le_bytes(word));
                }
            }
        }
        "GetVertexShaderConstantF"
        | "SetVertexShaderConstantF"
        | "GetPixelShaderConstantF"
        | "SetPixelShaderConstantF" => {
            let end = a[1].saturating_add(a[3]) as usize;
            if end > MAX_REGS[stage] || a[2] == 0 {
                return Ok(INVALID);
            }
            let r = &mut m.dx.render;
            let bank = &mut r.shaders.constants[stage];
            bank.resize(MAX_REGS[stage] * 4, 0);
            let values = &mut bank[a[1] as usize * 4..end * 4];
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
                    r.commands.extend([11, stage as u32, a[1], a[3]]);
                    r.commands.extend_from_slice(values);
                }
            }
        }
        _ => return Ok(0x8876086a),
    }
    Ok(0)
}
