//! Checked D3D token decoder and GLSL ES emitter. Only numeric operands and
//! fixed templates enter the output. Comments and debug metadata stay opaque.
mod legacy;
use super::*;
use std::fmt::Write;

const MAX_WORDS: usize = 8192;
const MAX_SOURCE: usize = 192 * 1024;
const MAX_EXPANDED: usize = 2048;
const REL: u32 = 1 << 13;

fn reg(t: u32) -> (u32, u32) {
    (((t >> 28) & 7) | ((t >> 8) & 24), t & 0x7ff)
}
fn lanes(bits: u32) -> String {
    (0..4)
        .filter(|i| bits & (1 << i) != 0)
        .map(|i| b"xyzw"[i] as char)
        .collect()
}
fn swizzle(t: u32) -> String {
    (0..4)
        .map(|i| b"xyzw"[((t >> (16 + i * 2)) & 3) as usize] as char)
        .collect()
}
fn valid(t: u32) -> bool {
    t & 0x8000_c000 == 0x8000_0000
}
fn label(t: u32) -> Option<u32> {
    let (18, l @ 0..=2047) = reg(t) else {
        return None;
    };
    valid(t).then_some(l)
}
#[derive(Clone, Copy)]
struct Version {
    pixel: bool,
    major: u32,
    minor: u32,
}
impl Version {
    fn parse(word: u32, stage: usize) -> Option<Self> {
        let pixel = stage == 1;
        if word >> 16 != 0xfffe + stage as u32 {
            return None;
        }
        let (major, minor) = ((word >> 8) & 255, word & 255);
        match (pixel, major, minor) {
            (false, 1, 1) | (true, 1, 1..=4) | (_, 2, 0 | 1) | (_, 3, 0) => Some(Self {
                pixel,
                major,
                minor,
            }),
            _ => None,
        }
    }
    fn floats(self) -> u32 {
        match (self.pixel, self.major) {
            (false, 1) => 96,
            (false, _) => 256,
            (true, 1) => 8,
            (true, 2) => 32,
            _ => 224,
        }
    }
    fn temps(self) -> u32 {
        match (self.pixel, self.major, self.minor) {
            (true, 1, 4) => 6,
            (true, 1, _) => 2,
            (_, 3, _) | (true, 2, 1) => 32,
            _ => 12,
        }
    }
    // SM1 lacks the instruction-length field. Counts include destination.
    fn implicit_len(self, op: u32) -> Option<usize> {
        Some(match op {
            0 | 0xfffd => 0,
            1 | 6 | 7 | 14..=16 | 19 | 35 | 36 | 78 | 79 => 2,
            2 | 3 | 5 | 8..=13 | 17 | 20..=24 | 32 | 33 | 89 => 3,
            4 | 18 | 80 | 88 => 4,
            81 => 5,
            64 | 66 if self.minor == 4 => 2,
            64..=66 => 1,
            67..=74 | 77 | 82..=86 => 2,
            76 => 3,
            87 => 1,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
struct Inst<'a> {
    op: u32,
    ctl: u32,
    pred: bool,
    args: &'a [u32],
    pair: Option<(u32, &'a [u32])>,
}

fn words(m: &Machine, p: u32, v: Version) -> Option<Vec<u32>> {
    let mut out = vec![m.memory.read_u32(p).ok()?];
    let read = |i: usize| m.memory.read_u32(p.checked_add(i as u32 * 4)?).ok();
    let mut count = 0;
    while out.len() < MAX_WORDS {
        let t = read(out.len())?;
        out.push(t);
        if t == 0xffff {
            return Some(out);
        }
        let op = t & 65535;
        let n = if op == 0xfffe {
            ((t >> 16) & 0x7fff) as usize
        } else {
            count += 1;
            if count > 768 || t & 0xa000_0000 != 0 {
                return None;
            }
            if v.major == 1 {
                v.implicit_len(op)?
            } else {
                ((t >> 24) & 15) as usize
            }
        };
        if out.len() + n >= MAX_WORDS {
            return None;
        }
        for _ in 0..n {
            out.push(read(out.len())?)
        }
    }
    None
}
#[derive(Clone, Copy)]
enum Block {
    If(bool),
    Loop(bool),
}
struct Translator {
    v: Version,
    inputs: Signature,
    outputs: [u32; 12],
    routing: Vec<(usize, u32, String)>,
    ps_inputs: [u32; 10],
    defs: BTreeMap<(u32, u32), String>,
    declared: u32,
    dimensions: u32,
    samplers: u32,
    output: u32,
    depth: bool,
    code: String,
    blocks: Vec<Block>,
    expanded: usize,
    relative: bool,
    pads: Vec<(u32, u32)>,
    written_inputs: [bool; 16],
}

pub(super) fn translate(m: &Machine, p: u32, stage: usize) -> Option<Shader> {
    let v = Version::parse(m.memory.read_u32(p).ok()?, stage)?;
    let tokens = words(m, p, v)?;
    let mut t = Translator {
        v,
        inputs: [None; 16],
        outputs: [0; 12],
        routing: Vec::new(),
        ps_inputs: [0; 10],
        defs: BTreeMap::new(),
        declared: 0,
        dimensions: 0,
        samplers: 0,
        output: 0,
        depth: false,
        code: String::new(),
        blocks: vec![],
        expanded: 0,
        relative: false,
        pads: Vec::new(),
        written_inputs: [false; 16],
    };
    let mut sections = BTreeMap::<u32, Vec<Inst>>::new();
    const MAIN: u32 = u32::MAX;
    let mut section = MAIN;
    let mut ended = false;
    let mut ip = 1;
    while ip < tokens.len() - 1 {
        let tkn = tokens[ip];
        ip += 1;
        let op = tkn & 65535;
        if op == 0xfffe {
            ip += ((tkn >> 16) & 0x7fff) as usize;
            continue;
        }
        let len = if v.major == 1 {
            v.implicit_len(op)?
        } else {
            ((tkn >> 24) & 15) as usize
        };
        let args = &tokens[ip..ip + len];
        ip += len;
        let inst = Inst {
            op,
            ctl: (tkn >> 16) & 255,
            pred: tkn & (1 << 28) != 0,
            args,
            pair: None,
        };
        if tkn & 0x4000_0000 != 0 {
            // Both parts of a PS1 co-issued instruction read the old registers.
            let last = sections.get_mut(&section)?.last_mut()?;
            if !v.pixel
                || v.major != 1
                || inst.pred
                || inst.ctl != 0
                || last.pair.is_some()
                || !legacy::paired(last.op, last.args, op, args)
            {
                return None;
            }
            last.pair = Some((op, args));
            continue;
        }
        if (inst.pred && v.major == 1) || (matches!(op, 28 | 30) && (inst.pred || inst.ctl != 0)) {
            return None;
        }
        if op == 30 && args.len() == 1 && ended {
            section = label(args[0])?;
            if sections.contains_key(&section) {
                return None;
            }
            sections.insert(section, Vec::new());
            ended = false;
            continue;
        }
        if ended {
            return None;
        }
        match op {
            28 if args.is_empty() && v.major >= 2 => ended = true,
            31 | 47 | 48 | 81 if section == MAIN && !inst.pred && inst.ctl == 0 => {
                t.declare(op, args)?
            }
            _ => sections.entry(section).or_default().push(inst),
        }
    }
    if section != MAIN && !ended {
        return None;
    }
    if v.major == 1 && v.pixel {
        for i in 0..6 {
            writeln!(t.code, "tc[{i}]=stageIO[{i}];").ok()?;
        }
    }
    t.section(&sections, MAIN, 0)?;
    if !t.blocks.is_empty() || !t.pads.is_empty() {
        return None;
    }
    if v.major == 1 && v.pixel && t.output != 0 {
        t.code.push_str("result=r[0];\n");
    } else if t.output != 15 {
        return None;
    }
    if t.depth {
        t.code.push_str("gl_FragDepth=clamp(depthOut.x,0.,1.);\n");
    }
    let mut pre = String::new();
    if !v.pixel && v.major == 3 {
        // VS3 can address output registers through aL. Delay semantic
        // routing until all masked and indexed writes are complete.
        pre.push_str("vec4 outReg[12];\n");
        for (i, mask, name) in &t.routing {
            let lane = lanes(*mask);
            writeln!(t.code, "{name}.{lane}=outReg[{i}].{lane};").ok()?;
        }
    }
    if t.relative && t.defs.keys().any(|k| k.0 == 2) {
        let count = v.floats();
        writeln!(
            pre,
            "vec4 localC[{count}]; for(int k=0;k<{count};k++)localC[k]=fc[k];"
        )
        .ok()?;
        for (&(ty, n), val) in &t.defs {
            if ty == 2 {
                writeln!(pre, "localC[{n}]={val};").ok()?
            }
        }
    } else if t.relative {
        pre.push_str("#define localC fc\n");
    }
    if !v.pixel {
        for i in 0..16 {
            if t.written_inputs[i] && t.inputs[i].is_none() {
                if v.major != 1 {
                    return None;
                }
                // VS 1.1 consumes elements in declaration order.
                t.inputs[i] = Some((255, i as u8));
            }
        }
    }
    pre.push_str(&t.code);
    if pre.len() > MAX_SOURCE {
        return None;
    }
    Some(Shader {
        tokens,
        body: pre,
        inputs: t.inputs,
        samplers: t.samplers,
        dimensions: t.dimensions,
    })
}

fn semantic(usage: u32, index: u32) -> Option<String> {
    match (usage, index) {
        (5, 0..=7) => Some(format!("stageIO[{index}]")),
        (10, 0 | 1) => Some(format!("stageIO[{}]", 8 + index)),
        _ => None,
    }
}
impl Translator {
    fn declare(&mut self, op: u32, a: &[u32]) -> Option<()> {
        if op != 31 {
            let (&dst, values) = a.split_first()?;
            if !valid(dst) || dst & REL != 0 {
                return None;
            }
            let k = reg(dst);
            let expr = match (op, k, values) {
                (81, (2, n), [x, y, z, w]) if n < self.v.floats() => {
                    format!("uintBitsToFloat(uvec4({x}u,{y}u,{z}u,{w}u))")
                }
                (48, (7, 0..=15), [x, y, z, w]) => {
                    format!("vec4(ivec4(uvec4({x}u,{y}u,{z}u,{w}u)))")
                }
                (47, (14, 0..=15), [b]) => format!("vec4({}.)", u32::from(*b != 0)),
                _ => return None,
            };
            if self.defs.insert(k, expr).is_some() {
                return None;
            }
            return Some(());
        }
        let &[usage, dst] = a else { return None };
        if !valid(dst) || dst & REL != 0 || usage >> 31 == 0 {
            return None;
        }
        let (use_, index) = (usage & 31, (usage >> 16) & 15);
        let (ty, n) = reg(dst);
        let i = n as usize;
        match (self.v.pixel, self.v.major, ty) {
            (false, _, 1) if i < 16 && use_ <= 13 => {
                if self.inputs[i].replace((use_ as u8, index as u8)).is_some() {
                    return None;
                }
            }
            (false, 3, 6) if i < 12 => {
                let name = match (use_, index) {
                    (0, 0) => "result".to_string(),
                    (4, 0) => "pointOut".to_string(),
                    (11, 0) => "fogOut".to_string(),
                    _ => semantic(use_, index)?,
                };
                let mask = (dst >> 16) & 15;
                if mask == 0
                    || self.outputs[i] & mask != 0
                    || self
                        .routing
                        .iter()
                        .any(|(_, bits, target)| *target == name && *bits & mask != 0)
                {
                    return None;
                }
                self.outputs[i] |= mask;
                self.routing.push((i, mask, name));
            }
            (true, 3, 1) if i < 10 => {
                let src = semantic(use_, index)?;
                let bits = (dst >> 16) & 15;
                if bits == 0 || self.ps_inputs[i] & bits != 0 {
                    return None;
                }
                let mask = lanes(bits);
                writeln!(self.code, "v[{i}].{mask}={src}.{mask};").ok()?;
                self.ps_inputs[i] |= bits;
            }
            (true, 3, 17) if i < 2 => {}
            (true, 2, 1) if i < 2 => {}
            (true, 2, 3) if i < 8 => {}
            (_, _, 10)
                if (2..=4).contains(&((usage >> 27) & 15))
                    && (if self.v.pixel {
                        i < 16
                    } else {
                        self.v.major == 3 && i < 4
                    }) =>
            {
                if self.declared & (1 << i) != 0 {
                    return None;
                }
                self.dimensions |= (((usage >> 27) & 15) - 2) << (i * 2);
                self.declared |= 1 << i;
            }
            _ => return None,
        }
        Some(())
    }

    fn indexed(&mut self, t: u32, a: &mut &[u32], max: u32) -> Option<String> {
        let n = reg(t).1;
        if n >= max {
            return None;
        }
        if t & REL == 0 {
            return Some(n.to_string());
        }
        let offset = if self.v.major == 1 && !self.v.pixel {
            "addr.x".to_owned()
        } else {
            let r = take(a)?;
            if !valid(r) || r & REL != 0 {
                return None;
            }
            match reg(r) {
                (3, 0) if !self.v.pixel => format!("addr.{}", swizzle(r).chars().next()?),
                (15, 0) if self.blocks.iter().any(|b| matches!(b, Block::Loop(true))) => {
                    "aL".into()
                }
                _ => return None,
            }
        };
        Some(format!(
            "clamp({n}+int(clamp({offset},-65536.,65536.)),0,{})",
            max - 1
        ))
    }
    fn source(&mut self, a: &mut &[u32]) -> Option<String> {
        let t = take(a)?;
        if !valid(t) {
            return None;
        }
        let (ty, n) = reg(t);
        let pixel = self.v.pixel;
        let sm = self.v.major;
        if t & REL != 0 && !matches!((pixel, sm, ty), (false, _, 2) | (_, 3, 1)) {
            return None;
        }
        let base = match ty {
            0 if n < self.v.temps() => format!("r[{n}]"),
            1 if pixel && sm < 3 && n < 2 => format!("stageIO[{}]", 8 + n),
            1 if !pixel => {
                self.written_inputs[n.min(15) as usize] = true;
                format!("v[{}]", self.indexed(t, a, 16)?)
            }
            1 if n < 10 && sm == 3 && self.ps_inputs[n as usize] != 0 => {
                format!("v[{}]", self.indexed(t, a, 10)?)
            }
            2 if n < self.v.floats() => {
                if t & REL != 0 {
                    self.relative = true;
                    format!("localC[{}]", self.indexed(t, a, self.v.floats())?)
                } else {
                    self.defs
                        .get(&(2, n))
                        .cloned()
                        .unwrap_or_else(|| format!("fc[{n}]"))
                }
            }
            3 if pixel && sm == 1 && n < 6 => format!("tc[{n}]"),
            3 if pixel && sm == 2 && n < 8 => format!("stageIO[{n}]"),
            3 if !pixel && n == 0 => "addr".into(),
            7 if n < 16 => self
                .defs
                .get(&(7, n))
                .cloned()
                .unwrap_or_else(|| format!("vec4(ic[{n}])")),
            14 if n < 16 => self
                .defs
                .get(&(14, n))
                .cloned()
                .unwrap_or_else(|| format!("vec4(bc[{}][{}]!=0?1.:0.)", n / 4, n % 4)),
            15 if n == 0 && self.blocks.iter().any(|b| matches!(b, Block::Loop(true))) => {
                "vec4(aL)".into()
            }
            17 if pixel && sm == 3 && n == 0 => {
                "vec4(gl_FragCoord.x-0.5,(inverted?gl_FragCoord.y:surfaceHeight-gl_FragCoord.y)-0.5,0.,1.)".into()
            }
            17 if pixel && sm == 3 && n == 1 => "vec4(gl_FrontFacing?1.:-1.)".into(),
            19 if n == 0 => "pred".into(),
            _ => return None,
        };
        let s = format!("{base}.{}", swizzle(t));
        Some(match (t >> 24) & 15 {
            0 => s,
            1 => format!("(-{s})"),
            2 => format!("({s}-0.5)"),
            3 => format!("(0.5-{s})"),
            4 => format!("(2.*{s}-1.)"),
            5 => format!("(1.-2.*{s})"),
            6 => format!("(1.-{s})"),
            7 => format!("(2.*{s})"),
            8 => format!("(-2.*{s})"),
            9 => format!("({s}/{s}.z)"),
            10 => format!("({s}/{s}.w)"),
            11 => format!("abs({s})"),
            12 => format!("(-abs({s}))"),
            13 => format!("vec4(equal({s},vec4(0.)))"),
            _ => return None,
        })
    }
    fn dest(&mut self, t: u32, a: &mut &[u32]) -> Option<String> {
        let (ty, n) = reg(t);
        let sm = self.v.major;
        let mask = (t >> 16) & 15;
        let vs_output = !self.v.pixel && sm == 3 && ty == 6;
        if !valid(t) || mask == 0 || (t & REL != 0 && !vs_output) || t & 0x0080_0000 != 0 {
            return None;
        }
        let name = match (self.v.pixel, ty) {
            (_, 0) if n < self.v.temps() => format!("r[{n}]"),
            (_, 19) if n == 0 => "pred".into(),
            (false, 3) if n == 0 => "addr".into(),
            (false, 4) if sm < 3 => match n {
                0 => "result",
                1 => "fogOut",
                2 => "pointOut",
                _ => return None,
            }
            .into(),
            (false, 5) if sm < 3 && n < 2 => format!("stageIO[{}]", 8 + n),
            (false, 6) if sm < 3 && n < 8 => format!("stageIO[{n}]"),
            (false, 6) if sm == 3 && n < 12 => {
                if self.outputs[n as usize] & mask != mask {
                    return None;
                }
                if self
                    .routing
                    .iter()
                    .any(|(i, _, name)| *i == n as usize && name == "result")
                {
                    self.output |= mask;
                }
                format!("outReg[{}]", self.indexed(t, a, 12)?)
            }
            (true, 3) if sm == 1 && n < 6 => format!("tc[{n}]"),
            (true, 8) if n == 0 && sm >= 2 => "result".into(),
            (true, 8) if (1..=3).contains(&n) && sm >= 2 => format!("target{n}"),
            (true, 9) if n == 0 && sm >= 2 => {
                self.depth = true;
                "depthOut".into()
            }
            _ => return None,
        };
        if name == "result" || (self.v.pixel && sm == 1 && ty == 0 && n == 0) {
            self.output |= mask
        }
        Some(name)
    }
    fn sampler(&mut self, index: u32) -> Option<String> {
        if self.v.pixel {
            if index >= 16 {
                return None;
            }
        } else if self.v.major != 3 || index >= 4 {
            return None;
        }
        if self.v.major >= 2 && self.declared & (1 << index) == 0 {
            return None;
        }
        let unit = if self.v.pixel { index } else { 16 + index };
        self.samplers |= 1 << unit;
        Some(format!("img{unit}"))
    }

    fn condition(&mut self, ctl: u32, args: &mut &[u32], compare: bool) -> Option<String> {
        let x = self.source(args)?;
        if !compare {
            return Some(format!("{x}.x!=0."));
        }
        let y = self.source(args)?;
        let relation = match ctl {
            1 => ">",
            2 => "==",
            3 => ">=",
            4 => "<",
            5 => "!=",
            6 => "<=",
            _ => return None,
        };
        Some(format!("{x}.x{relation}{y}.x"))
    }

    fn section(
        &mut self,
        sections: &BTreeMap<u32, Vec<Inst>>,
        id: u32,
        depth: usize,
    ) -> Option<()> {
        let start = self.blocks.len();
        if depth > 4 {
            return None;
        }
        for &Inst {
            op,
            ctl,
            pred,
            mut args,
            pair,
        } in sections.get(&id)?
        {
            self.expanded += 1;
            if self.expanded > MAX_EXPANDED
                || self.code.len() > MAX_SOURCE
                || self.blocks.len() > 32
            {
                return None;
            }
            if ctl != 0 && !matches!(op, 41 | 45 | 66 | 94) {
                return None;
            }
            let flow = matches!(op,25..=30|38..=45|96);
            if flow && (pred || self.v.major < 2) {
                return None;
            }
            match op {
                0 => {}
                25 | 26 => {
                    let target = label(take(&mut args)?)?;
                    if op == 26 {
                        let cond = self.condition(0, &mut args, false)?;
                        writeln!(self.code, "if({cond}){{").ok()?;
                    }
                    self.section(sections, target, depth + 1)?;
                    if op == 26 {
                        self.code.push_str("}\n")
                    }
                }
                27 | 38 => {
                    // loop aL,i# / rep i#
                    if op == 27 && reg(take(&mut args)?) != (15, 0) {
                        return None;
                    }
                    if reg(*args.first()?).0 != 7 {
                        return None;
                    }
                    let i = self.source(&mut args)?;
                    let j = self.expanded;
                    writeln!(
                        self.code,
                        "for(int j{j}=0;j{j}<clamp(int({i}.x),0,255)&&fuel>0;j{j}++){{ --fuel;"
                    )
                    .ok()?;
                    if op == 27 {
                        writeln!(self.code, "float aL={i}.y+float(j{j})*{i}.z;").ok()?;
                    }
                    self.blocks.push(Block::Loop(op == 27));
                }
                29 | 39 => {
                    if self.blocks.len() <= start
                        || !matches!(self.blocks.pop()?,Block::Loop(b) if b==(op==29))
                    {
                        return None;
                    }
                    self.code.push_str("}\n");
                }
                40 | 41 => {
                    let cond = self.condition(ctl, &mut args, op == 41)?;
                    writeln!(self.code, "if({cond}){{").ok()?;
                    self.blocks.push(Block::If(false));
                }
                42 => {
                    if self.blocks.len() <= start || !matches!(self.blocks.pop()?, Block::If(false))
                    {
                        return None;
                    }
                    self.blocks.push(Block::If(true));
                    self.code.push_str("}else{\n");
                }
                43 => {
                    if self.blocks.len() <= start || !matches!(self.blocks.pop()?, Block::If(_)) {
                        return None;
                    }
                    self.code.push_str("}\n");
                }
                44 | 45 | 96 => {
                    if !self.blocks[start..]
                        .iter()
                        .any(|b| matches!(b, Block::Loop(_)))
                    {
                        return None;
                    }
                    if op != 44 {
                        let cond = self.condition(ctl, &mut args, op == 45)?;
                        write!(self.code, "if({cond})").ok()?;
                    }
                    self.code.push_str("break;\n");
                }
                65 if self.v.pixel && !pred => {
                    let token = take(&mut args)?;
                    if !valid(token) {
                        return None;
                    }
                    let src = match reg(token) {
                        (0, n) if n < self.v.temps() => format!("r[{n}]"),
                        (3, n) if n < 8 && self.v.major == 2 => format!("stageIO[{n}]"),
                        (3, n) if n < 6 && self.v.major == 1 => format!("tc[{n}]"),
                        (1, n) if n < 10 && self.v.major == 3 => format!("v[{n}]"),
                        _ => return None,
                    };
                    let lanes = if self.v.major == 1 { ".xyz" } else { "" };
                    writeln!(
                        self.code,
                        "if(any(lessThan({src}{lanes},vec4(0.){lanes})))discard;"
                    )
                    .ok()?;
                }
                0xfffd if self.v.pixel && self.v.major == 1 && self.v.minor == 4 => {}
                71 | 73 | 84 | 87 if self.v.pixel && self.v.major == 1 => {
                    self.pad_or_depth(op, &mut args)?
                }
                _ => {
                    let (target, mask, expr) = self.calculate(op, ctl, pred, &mut args)?;
                    if let Some((op2, mut rest)) = pair {
                        let (second, other, rhs) = self.calculate(op2, 0, false, &mut rest)?;
                        if !rest.is_empty() {
                            return None;
                        }
                        writeln!(self.code,"{{ vec4 tmpA={expr}; vec4 tmpB={rhs}; {target}.{mask}=tmpA.{mask}; {second}.{other}=tmpB.{other}; }}").ok()?;
                    } else {
                        writeln!(self.code, "{target}.{mask}=({expr}).{mask};").ok()?;
                    }
                }
            }
            if !args.is_empty() {
                return None;
            }
        }
        (self.blocks.len() == start).then_some(())
    }

    fn calculate(
        &mut self,
        op: u32,
        ctl: u32,
        pred: bool,
        a: &mut &[u32],
    ) -> Option<(String, String, String)> {
        let dst = take(a)?;
        let mask = (dst >> 16) & 15;
        let name = self.dest(dst, a)?;
        let condition = if pred {
            if reg(*a.first()?) != (19, 0) {
                return None;
            }
            Some(self.source(a)?)
        } else {
            None
        };
        let old_pixel = self.v.major == 1 && self.v.pixel;
        let mut expr = match op {
            64..=70 | 72 | 74 | 76 | 77 | 82 | 83 | 85 | 86 | 89 if old_pixel => {
                self.legacy_texture(op, dst, a)?
            }
            66 | 93 | 95 if (self.v.pixel || op == 95) && self.v.major >= 2 => {
                let x = self.source(a)?;
                let s = take(a)?;
                let (10, index) = reg(s) else { return None };
                if !valid(s) || s & REL != 0 {
                    return None;
                }
                let sampler = self.sampler(index)?;
                let coord = if self.dimensions >> (2 * index) & 3 == 0 {
                    "xy"
                } else {
                    "xyz"
                };
                let expr = match (op, ctl) {
                    (66, 0) => format!("texture({sampler},{x}.{coord})"),
                    (66, 1) => format!("texture({sampler},{x}.{coord}/{x}.w)"),
                    (66, 2) => format!("texture({sampler},{x}.{coord},{x}.w)"),
                    (93, 0) => {
                        let y = self.source(a)?;
                        let z = self.source(a)?;
                        format!("textureGrad({sampler},{x}.{coord},{y}.{coord},{z}.{coord})")
                    }
                    (95, 0) if self.v.major == 3 => {
                        format!("textureLod({sampler},{x}.{coord},{x}.w)")
                    }
                    _ => return None,
                };
                if self.v.major == 3 {
                    format!("{expr}.{}", swizzle(s))
                } else {
                    expr
                }
            }
            20..=24 => {
                let x = self.source(a)?;
                let (cols, rows) = match op {
                    20 => (4, 4),
                    21 => (4, 3),
                    22 => (3, 4),
                    23 => (3, 3),
                    _ => (3, 2),
                };
                let b = *a.first()?;
                if reg(b).0 != 2 || mask >> rows != 0 {
                    return None;
                }
                let suffix = if cols == 3 { ".xyz" } else { "" };
                let mut results = vec![];
                for i in 0..rows {
                    let mut row = a.to_vec();
                    row[0] = b.checked_add(i)?;
                    let mut row = row.as_slice();
                    let y = self.source(&mut row)?;
                    if !row.is_empty() {
                        return None;
                    }
                    results.push(format!("dot({x}{suffix},{y}{suffix})"));
                }
                *a = &[];
                results.resize(4, "0.".into());
                format!("vec4({})", results.join(","))
            }
            _ => {
                let x = self.source(a)?;
                match op {
                    1 => {
                        if name == "addr" {
                            format!("floor({x})")
                        } else {
                            x
                        }
                    }
                    6 => format!("vec4(1./{x}.x)"),
                    7 => format!("vec4(inversesqrt(abs({x}.x)))"),
                    14 => format!("vec4(exp2({x}.x))"),
                    15 => format!("vec4(log2(abs({x}.x)))"),
                    16 => format!(
                        "vec4(1.,max({x}.x,0.),{x}.x>0.?pow(max({x}.y,0.),\
                         clamp({x}.w,-128.,128.)):0.,1.)"
                    ),
                    19 => format!("fract({x})"),
                    34 => {
                        self.source(a)?;
                        self.source(a)?;
                        format!("sign({x})")
                    }
                    35 => format!("abs({x})"),
                    36 if mask & 8 == 0 => format!("vec4(normalize({x}.xyz),0.)"),
                    37 if mask & 12 == 0 => {
                        if self.v.major < 3 {
                            self.source(a)?;
                            self.source(a)?;
                        }
                        format!("vec4(cos({x}.x),sin({x}.x),0.,0.)")
                    }
                    46 if name == "addr" => format!("roundEven({x})"),
                    78 if self.v.major == 1 => {
                        format!("vec4(exp2(floor({x}.x)),fract({x}.x),exp2({x}.x),1.)")
                    }
                    78 => format!("vec4(exp2({x}.x))"),
                    79 if self.v.major == 1 => {
                        let l = format!("log2(abs({x}.x))");
                        format!("vec4(floor({l}),abs({x}.x)/exp2(floor({l})),{l},1.)")
                    }
                    79 => format!("vec4(log2(abs({x}.x)))"),
                    91 if self.v.pixel => format!("dFdx({x})"),
                    92 if self.v.pixel => format!("((inverted?1.:-1.)*dFdy({x}))"),
                    _ => {
                        let y = self.source(a)?;
                        match op {
                            2 => format!("{x}+{y}"),
                            3 => format!("{x}-{y}"),
                            5 => format!("{x}*{y}"),
                            8 => format!("vec4(dot({x}.xyz,{y}.xyz))"),
                            9 => format!("vec4(dot({x},{y}))"),
                            10 => format!("min({x},{y})"),
                            11 => format!("max({x},{y})"),
                            12 => format!("vec4(lessThan({x},{y}))"),
                            13 => format!("vec4(greaterThanEqual({x},{y}))"),
                            17 => format!("vec4(1.,{x}.y*{y}.y,{x}.z,{y}.w)"),
                            32 => format!("vec4(pow(abs({x}.x),{y}.x))"),
                            33 if mask & 8 == 0 => format!("vec4(cross({x}.xyz,{y}.xyz),0.)"),
                            94 if name == "pred" => {
                                let cmp = match ctl {
                                    1 => "greaterThan",
                                    2 => "equal",
                                    3 => "greaterThanEqual",
                                    4 => "lessThan",
                                    5 => "notEqual",
                                    6 => "lessThanEqual",
                                    _ => return None,
                                };
                                format!("vec4({cmp}({x},{y}))")
                            }
                            _ => {
                                let z = self.source(a)?;
                                match op {
                                    4 => format!("{x}*{y}+{z}"),
                                    18 => format!("mix({z},{y},{x})"),
                                    80 if old_pixel => {
                                        format!("mix({z},{y},greaterThan({x},vec4(0.5)))")
                                    }
                                    88 => format!("mix({z},{y},greaterThanEqual({x},vec4(0.)))"),
                                    90 => format!("vec4(dot({x}.xy,{y}.xy)+{z}.x)"),
                                    _ => return None,
                                }
                            }
                        }
                    }
                }
            }
        };
        let shift = (dst >> 24) & 15;
        if shift != 0 {
            if !old_pixel || !(1..=3).contains(&shift) && shift < 13 {
                return None;
            }
            expr = if shift < 4 {
                format!("({expr})*{}.", 1 << shift)
            } else {
                format!("({expr})/{}.", 1 << (16 - shift))
            };
        }
        if dst & (1 << 20) != 0 {
            expr = format!("clamp({expr},0.,1.)")
        }
        if let Some(p) = condition {
            expr = format!("mix({name},({expr}),notEqual({p},vec4(0.)))")
        }
        let mask = lanes(mask);
        Some((name, mask, expr))
    }
}
fn take(a: &mut &[u32]) -> Option<u32> {
    let (&t, rest) = a.split_first()?;
    *a = rest;
    Some(t)
}
