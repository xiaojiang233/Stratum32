//! Basic-block micro-op interpreter with code-generation invalidation,
//! direct block linking, lazy arithmetic flags, and bulk REP string ops.
use super::{alu::*, Cpu, CpuBackend, EAX, EBP, ECX, EDI, EDX, ESI, ESP};
#[cfg(target_arch = "wasm32")]
pub(super) mod jit;
use crate::{memory::Memory, Result};
use iced_x86::{ConditionCode, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

const MAX_BLOCK_OPS: usize = 64;
const MAX_BLOCKS: usize = 65_536;
const TABLE_LEN: usize = 2 * MAX_BLOCKS; // power of 2, at most 75% occupied
const UNLINKED: u32 = u32::MAX;
const NO_REG: u8 = 8;

#[inline(always)]
fn width_code(w: usize) -> u8 {
    match w {
        1 => 0,
        2 => 1,
        _ => 2,
    }
}
#[inline(always)]
fn code_width(wc: u8) -> usize {
    1usize << wc
}
#[inline(always)]
fn width_mask(w: usize) -> u32 {
    u32::MAX >> (32 - w * 8)
}
#[inline(always)]
fn sign_bit(w: usize) -> u32 {
    1u32 << (w * 8 - 1)
}
#[inline(always)]
fn read_gpr(regs: &[u32; 8], r: usize, w: usize) -> u32 {
    regs[r] & width_mask(w)
}
#[inline(always)]
fn write_gpr(regs: &mut [u32; 8], r: usize, w: usize, v: u32) {
    if w == 4 {
        regs[r] = v;
    } else {
        let m = width_mask(w);
        regs[r] = (regs[r] & !m) | (v & m);
    }
}
#[inline(always)]
fn load_w(mem: &Memory, addr: u32, w: usize) -> Result<u32> {
    match w {
        1 => Ok(mem.read_u8(addr)? as u32),
        2 => Ok(mem.read_u16(addr)? as u32),
        _ => mem.read_u32(addr),
    }
}
#[inline(always)]
fn store_w(mem: &mut Memory, addr: u32, w: usize, v: u32) -> Result<()> {
    match w {
        1 => mem.write_u8(addr, v as u8),
        2 => mem.write_u16(addr, v as u16),
        _ => mem.write_u32(addr, v),
    }
}

#[derive(Clone, Copy)]
enum FlagOp {
    None,
    Add,
    Sub,
    Logic,
    Inc,
    Dec,
}

#[derive(Clone, Copy)]
struct LazyFlags {
    op: FlagOp,
    width: u8,
    saved_cf: bool,
    lhs: u32,
    rhs: u32,
    res: u32,
}

impl LazyFlags {
    #[inline(always)]
    fn empty() -> Self {
        Self {
            op: FlagOp::None,
            width: 4,
            saved_cf: false,
            lhs: 0,
            rhs: 0,
            res: 0,
        }
    }
    #[inline(always)]
    fn cf(&self, eflags: u32) -> bool {
        match self.op {
            FlagOp::None => eflags & CF != 0,
            FlagOp::Add => self.res < self.lhs,
            FlagOp::Sub => self.lhs < self.rhs,
            FlagOp::Logic => false,
            FlagOp::Inc | FlagOp::Dec => self.saved_cf,
        }
    }
    #[inline(always)]
    fn of(&self, eflags: u32) -> bool {
        let s = sign_bit(self.width as usize);
        match self.op {
            FlagOp::None => eflags & OF != 0,
            FlagOp::Add | FlagOp::Inc => (!(self.lhs ^ self.rhs) & (self.lhs ^ self.res) & s) != 0,
            FlagOp::Sub | FlagOp::Dec => ((self.lhs ^ self.rhs) & (self.lhs ^ self.res) & s) != 0,
            FlagOp::Logic => false,
        }
    }
    #[inline(always)]
    fn sf(&self, eflags: u32) -> bool {
        match self.op {
            FlagOp::None => eflags & SF != 0,
            _ => (self.res & sign_bit(self.width as usize)) != 0,
        }
    }
    #[inline(always)]
    fn zf(&self, eflags: u32) -> bool {
        match self.op {
            FlagOp::None => eflags & ZF != 0,
            _ => self.res == 0,
        }
    }
    #[inline(always)]
    fn pf(&self, eflags: u32) -> bool {
        match self.op {
            FlagOp::None => eflags & PF != 0,
            _ => (self.res as u8).count_ones() & 1 == 0,
        }
    }
    #[inline(always)]
    fn cond(&self, eflags: u32, cc: u8) -> bool {
        match cc {
            0 => self.of(eflags),
            1 => !self.of(eflags),
            2 => self.cf(eflags),
            3 => !self.cf(eflags),
            4 => self.zf(eflags),
            5 => !self.zf(eflags),
            6 => self.cf(eflags) || self.zf(eflags),
            7 => !self.cf(eflags) && !self.zf(eflags),
            8 => self.sf(eflags),
            9 => !self.sf(eflags),
            10 => self.pf(eflags),
            11 => !self.pf(eflags),
            12 => match self.op {
                FlagOp::Sub => {
                    let w = self.width as usize;
                    signed(self.lhs, w) < signed(self.rhs, w)
                }
                _ => self.sf(eflags) != self.of(eflags),
            },
            13 => match self.op {
                FlagOp::Sub => {
                    let w = self.width as usize;
                    signed(self.lhs, w) >= signed(self.rhs, w)
                }
                _ => self.sf(eflags) == self.of(eflags),
            },
            14 => match self.op {
                FlagOp::Sub => {
                    let w = self.width as usize;
                    signed(self.lhs, w) <= signed(self.rhs, w)
                }
                _ => self.zf(eflags) || self.sf(eflags) != self.of(eflags),
            },
            _ => match self.op {
                FlagOp::Sub => {
                    let w = self.width as usize;
                    signed(self.lhs, w) > signed(self.rhs, w)
                }
                _ => !self.zf(eflags) && self.sf(eflags) == self.of(eflags),
            },
        }
    }
    #[inline(always)]
    fn flush(&mut self, eflags: &mut u32) {
        let op = self.op;
        if matches!(op, FlagOp::None) {
            return;
        }
        let mut clear = CF | PF | ZF | SF | OF;
        if !matches!(op, FlagOp::Logic) {
            clear |= AF;
        }
        let mut f = *eflags & !clear;
        if self.cf(*eflags) {
            f |= CF;
        }
        if self.of(*eflags) {
            f |= OF;
        }
        if self.sf(*eflags) {
            f |= SF;
        }
        if self.res == 0 {
            f |= ZF;
        }
        if (self.res as u8).count_ones() & 1 == 0 {
            f |= PF;
        }
        if !matches!(op, FlagOp::Logic) && ((self.lhs ^ self.rhs ^ self.res) & 16 != 0) {
            f |= AF;
        }
        *eflags = f;
        self.op = FlagOp::None;
    }
    #[inline(always)]
    fn record_alu(&mut self, eflags: &mut u32, sub: u8, w: usize, a: u32, b: u32) -> u32 {
        // Logic leaves AF undefined on x86. Match Cpu::alu's policy of
        // preserving it, including when the previous writer is still lazy.
        if sub >= 3 && !matches!(self.op, FlagOp::None | FlagOp::Logic) {
            *eflags = (*eflags & !AF) | ((self.lhs ^ self.rhs ^ self.res) & AF);
        }
        let m = width_mask(w);
        let a = a & m;
        let b = b & m;
        match sub {
            0 => {
                let res = a.wrapping_add(b) & m;
                *self = Self {
                    op: FlagOp::Add,
                    width: w as u8,
                    saved_cf: false,
                    lhs: a,
                    rhs: b,
                    res,
                };
                res
            }
            1 | 2 => {
                let res = a.wrapping_sub(b) & m;
                *self = Self {
                    op: FlagOp::Sub,
                    width: w as u8,
                    saved_cf: false,
                    lhs: a,
                    rhs: b,
                    res,
                };
                res
            }
            3 | 6 => {
                let res = a & b;
                *self = Self {
                    op: FlagOp::Logic,
                    width: w as u8,
                    saved_cf: false,
                    lhs: a,
                    rhs: b,
                    res,
                };
                res
            }
            4 => {
                let res = a | b;
                *self = Self {
                    op: FlagOp::Logic,
                    width: w as u8,
                    saved_cf: false,
                    lhs: a,
                    rhs: b,
                    res,
                };
                res
            }
            _ => {
                let res = a ^ b;
                *self = Self {
                    op: FlagOp::Logic,
                    width: w as u8,
                    saved_cf: false,
                    lhs: a,
                    rhs: b,
                    res,
                };
                res
            }
        }
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Kind {
    Nop,
    Xlat,
    Carry,
    MovRR,
    MovRI,
    MovRM,
    MovMR,
    MovMI,
    Lods,
    Stos,
    MovzxRR,
    MovzxRM,
    MovsxRR,
    MovsxRM,
    Lea,
    PushR,
    PushI,
    PushM,
    PopR,
    PopM,
    Leave,
    AluRR,
    AluRI,
    AluHighI,
    AluRM,
    AluMR,
    AluMI,
    IncR,
    DecR,
    IncM,
    DecM,
    ShiftRI,
    ShiftRC,
    ShiftMI,
    ImulRR,
    ImulRM,
    ImulRRI,
    DivR,
    DivM,
    NegR,
    NotR,
    Cdq,
    SetccR,
    CmovRR,
    CmovRM,
    FldM32,
    FldM64,
    FldSt,
    Fldz,
    Fld1,
    FildM32,
    FildM64,
    FstM32,
    FstpM32,
    FstpM64,
    FstSt,
    FstpSt,
    FopM32,
    FopM64,
    FopSt,
    FcomSt,
    FcomM32,
    FcomM64,
    Fxch,
    Ffree,
    Fchs,
    Fabs,
    Fsqrt,
    FnstswAx,
    // Terminators (always the final op of a block):
    JmpRel,
    JmpInd,
    JccRel,
    CountBranch,
    CallRel,
    CallInd,
    Ret,
    RepMovs,
    RepStos,
    BlockEnd,
    Fallback,
    FallbackTerm,
}

#[derive(Clone, Copy)]
struct Op {
    k: Kind,
    r: u8,
    b: u8, // base (0..7 or 8=none) | (index << 4), or src_reg for RR ops
    s: u8, // scale_shift (0..3) | (seg_fs << 2) | (width_code << 3) | (sub << 5)
    disp: u32,
    imm: u32,
}

impl Op {
    #[inline(always)]
    fn ea(&self, regs: &[u32; 8], fs_base: u32) -> u32 {
        let mut addr = self.disp;
        let base = (self.b & 15) as usize;
        let index = (self.b >> 4) as usize;
        if base < 8 {
            addr = addr.wrapping_add(regs[base]);
        }
        if index < 8 {
            addr = addr.wrapping_add(regs[index] << (self.s & 3));
        }
        if self.s & 4 != 0 {
            addr = addr.wrapping_add(fs_base);
        }
        addr
    }
    fn x87_operand(&self, cpu: &Cpu, mem: &Memory) -> Result<f64> {
        match self.k {
            Kind::FopSt | Kind::FcomSt => cpu.fpu.get(self.b as usize),
            Kind::FopM64 | Kind::FcomM64 => mem
                .bytes(self.ea(&cpu.regs, cpu.fs_base), 8)
                .map(|bytes| f64::from_le_bytes(bytes.try_into().unwrap())),
            Kind::FopM32 | Kind::FcomM32 => mem
                .read_u32(self.ea(&cpu.regs, cpu.fs_base))
                .map(|bits| f32::from_bits(bits) as f64),
            _ => unreachable!(),
        }
    }
    #[inline(always)]
    fn w(&self) -> usize {
        code_width((self.s >> 3) & 3)
    }
    #[inline(always)]
    fn sub(&self) -> u8 {
        self.s >> 5
    }
}

struct FallbackEntry {
    ins: Instruction,
    policy: Rollback,
}

// Pre-classify fallback instructions at decode time. A single-destination
// integer ALU instruction can change flags before its final checked store,
// but does not touch the other CPU banks until all accesses succeed.
enum Rollback {
    Flags,
    Float,
    Full,
    Step,
}

fn rollback(ins: &Instruction, first: u8) -> Rollback {
    use Mnemonic::*;
    if ins.is_invalid() || ins.mnemonic() == Pushad {
        Rollback::Step
    } else if (0xd8..=0xdf).contains(&first) {
        Rollback::Float
    } else if ins.is_string_instruction()
        || matches!(
            ins.mnemonic(),
            Mov | Movsx
                | Movzx
                | Lea
                | Add
                | Sub
                | Adc
                | Sbb
                | Cmp
                | And
                | Or
                | Xor
                | Test
                | Shl
                | Shr
                | Sar
                | Inc
                | Dec
                | Neg
                | Not
                | Mul
                | Rol
                | Ror
        )
    {
        Rollback::Flags
    } else {
        Rollback::Full
    }
}

struct Block {
    ops: Vec<Op>,
    ips: Vec<u32>, // length == ops.len() + 1; ips[ops.len()] == fallthrough ip
    taken_link: u32,
    fall_link: u32,
    // Only a hint for the Wasm region builder. Neither tier dispatches
    // an indirect branch without reading its actual operand.
    #[cfg(target_arch = "wasm32")]
    indirect_targets: [u32; 3],
}

#[cfg(target_arch = "wasm32")]
impl Block {
    fn record_target(targets: &mut [u32; 3], dest: u32) {
        if !targets.contains(&dest) {
            targets.rotate_right(1);
            targets[0] = dest;
        }
    }
}

pub struct BlockInterpreter {
    blocks: Vec<Block>,
    block_limit: usize,
    table: Vec<(u32, u32)>, // (ip, block_id) or (_, UNLINKED)
    fallbacks: Vec<FallbackEntry>,
    code_gen: u64,
    epoch: u64,
}

impl Default for BlockInterpreter {
    fn default() -> Self {
        Self {
            blocks: Vec::new(),
            block_limit: MAX_BLOCKS,
            table: vec![(0, UNLINKED); TABLE_LEN],
            fallbacks: Vec::new(),
            code_gen: 0,
            epoch: 0,
        }
    }
}

#[inline(always)]
fn cond_code(c: ConditionCode) -> Option<u8> {
    Some(match c {
        ConditionCode::o => 0,
        ConditionCode::no => 1,
        ConditionCode::b => 2,
        ConditionCode::ae => 3,
        ConditionCode::e => 4,
        ConditionCode::ne => 5,
        ConditionCode::be => 6,
        ConditionCode::a => 7,
        ConditionCode::s => 8,
        ConditionCode::ns => 9,
        ConditionCode::p => 10,
        ConditionCode::np => 11,
        ConditionCode::l => 12,
        ConditionCode::ge => 13,
        ConditionCode::le => 14,
        ConditionCode::g => 15,
        ConditionCode::None => return None,
    })
}

fn alu_sub(op: Mnemonic) -> Option<u8> {
    Some(match op {
        Mnemonic::Add => 0,
        Mnemonic::Sub => 1,
        Mnemonic::Cmp => 2,
        Mnemonic::And => 3,
        Mnemonic::Or => 4,
        Mnemonic::Xor => 5,
        Mnemonic::Test => 6,
        _ => return None,
    })
}

fn gpr_low(reg: Register) -> Option<(u8, usize)> {
    if !reg.is_gpr() {
        return None;
    }
    let idx = reg.full_register32().number();
    if idx >= 8 || reg.size() > 4 {
        return None;
    }
    if matches!(
        reg,
        Register::AH | Register::BH | Register::CH | Register::DH
    ) {
        return None;
    }
    Some((idx as u8, reg.size()))
}

fn encode_mem(ins: &Instruction, ignore_seg: bool) -> Option<(u8, u8, u32)> {
    let base = ins.memory_base();
    let index = ins.memory_index();
    let b = if base == Register::None {
        NO_REG
    } else if base.is_gpr32() && base.number() < 8 {
        base.number() as u8
    } else {
        return None;
    };
    let i = if index == Register::None {
        NO_REG
    } else if index.is_gpr32() && index.number() < 8 {
        index.number() as u8
    } else {
        return None;
    };
    let scale_shift = match ins.memory_index_scale() {
        1 => 0u8,
        2 => 1,
        4 => 2,
        8 => 3,
        _ => return None,
    };
    let seg_fs = match ins.segment_prefix() {
        Register::None | Register::DS | Register::SS | Register::CS | Register::ES => false,
        Register::FS => !ignore_seg,
        _ => return None,
    };
    Some((
        b | (i << 4),
        scale_shift | if seg_fs { 4 } else { 0 },
        ins.memory_displacement32(),
    ))
}

fn mem_width(ins: &Instruction) -> Option<usize> {
    let sz = ins.memory_size().size();
    matches!(sz, 1 | 2 | 4).then_some(sz)
}

fn is_imm_kind(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Immediate8
            | OpKind::Immediate16
            | OpKind::Immediate32
            | OpKind::Immediate8to32
            | OpKind::Immediate8to16
    )
}

fn pack_s(mem_s: u8, w: usize, sub: u8) -> u8 {
    mem_s | (width_code(w) << 3) | (sub << 5)
}

fn is_term_mnemonic(ins: &Instruction) -> bool {
    use Mnemonic::*;
    ins.is_jcc_short_or_near()
        || ins.is_string_instruction()
        || matches!(
            ins.mnemonic(),
            Jmp | Call | Ret | Loop | Loope | Loopne | Jecxz | Popfd
        )
}

fn lower_fast(ins: &Instruction, data: &[u8]) -> Option<(Op, bool)> {
    use Mnemonic::*;
    if (0xd8..=0xdf).contains(&data[0]) {
        return lower_x87(ins);
    }
    if ins.is_string_instruction() {
        let seg = ins.segment_prefix();
        if ins.has_repne_prefix()
            || !matches!(seg, Register::None | Register::DS | Register::ES)
            || ins
                .op_kinds()
                .any(|k| matches!(k, OpKind::MemorySegSI | OpKind::MemoryESDI))
        {
            return None;
        }
        if !ins.has_rep_prefix() {
            let (k, pointer) = match ins.mnemonic() {
                Lodsb | Lodsw | Lodsd => (Kind::Lods, ESI),
                Stosb | Stosw | Stosd => (Kind::Stos, EDI),
                _ => return None,
            };
            return Some((
                Op {
                    k,
                    r: EAX as u8,
                    b: pointer as u8 | (NO_REG << 4),
                    s: pack_s(0, mem_width(ins)?, 0),
                    disp: 0,
                    imm: 0,
                },
                false,
            ));
        }
        let (k, w) = match ins.mnemonic() {
            Movsb => (Kind::RepMovs, 1),
            Movsw => (Kind::RepMovs, 2),
            Movsd => (Kind::RepMovs, 4),
            Stosb => (Kind::RepStos, 1),
            Stosw => (Kind::RepStos, 2),
            Stosd => (Kind::RepStos, 4),
            _ => return None,
        };
        return Some((
            Op {
                k,
                r: 0,
                b: 0,
                s: width_code(w) << 3,
                disp: 0,
                imm: 0,
            },
            true,
        ));
    }
    if ins.is_jcc_short_or_near() && ins.op0_kind() == OpKind::NearBranch32 {
        let cc = cond_code(ins.condition_code())?;
        return Some((
            Op {
                k: Kind::JccRel,
                r: cc,
                b: 0,
                s: 0,
                disp: ins.near_branch32(),
                imm: 0,
            },
            true,
        ));
    }
    let op = ins.mnemonic();
    let k0 = ins.op0_kind();
    let k1 = ins.op1_kind();
    let make = |k, r, b, s, disp, imm| Op {
        k,
        r,
        b,
        s,
        disp,
        imm,
    };
    match op {
        Xlatb if data[0] == 0xd7 => return Some((make(Kind::Xlat, EAX as u8, 0, 0, 0, 0), false)),
        Clc | Stc => return Some((make(Kind::Carry, 0, 0, 0, 0, u32::from(op == Stc)), false)),
        Loop | Loope | Loopne | Jecxz => {
            use iced_x86::Code;
            // Restrict the fast path to the ECX forms. Address-size overrides
            // may select CX even in a 32-bit code segment.
            let test = match ins.code() {
                Code::Loop_rel8_32_ECX => 0,
                Code::Loope_rel8_32_ECX => 1,
                Code::Loopne_rel8_32_ECX => 2,
                Code::Jecxz_rel8_32 => 3,
                _ => return None,
            };
            return Some((
                make(Kind::CountBranch, test, 0, 0, ins.near_branch32(), 0),
                true,
            ));
        }
        Nop => return Some((make(Kind::Nop, 0, 0, 0, 0, 0), false)),
        Leave if ins.code() == iced_x86::Code::Leaved => {
            return Some((make(Kind::Leave, 0, 0, 0, 0, 0), false))
        }
        Cdq => return Some((make(Kind::Cdq, 0, 0, 0, 0, 0), false)),
        Mov => {
            if k0 == OpKind::Register && k1 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                let (r1, w1) = gpr_low(ins.op1_register())?;
                if w0 == w1 {
                    return Some((make(Kind::MovRR, r0, r1, width_code(w0) << 3, 0, 0), false));
                }
            } else if k0 == OpKind::Register && is_imm_kind(k1) {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                return Some((
                    make(
                        Kind::MovRI,
                        r0,
                        0,
                        width_code(w0) << 3,
                        0,
                        ins.immediate(1) as u32,
                    ),
                    false,
                ));
            } else if k0 == OpKind::Register && k1 == OpKind::Memory {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                let (b, ms, disp) = encode_mem(ins, false)?;
                if mem_width(ins)? == w0 {
                    return Some((make(Kind::MovRM, r0, b, pack_s(ms, w0, 0), disp, 0), false));
                }
            } else if k0 == OpKind::Memory && k1 == OpKind::Register {
                let (r1, w1) = gpr_low(ins.op1_register())?;
                let (b, ms, disp) = encode_mem(ins, false)?;
                if mem_width(ins)? == w1 {
                    return Some((make(Kind::MovMR, r1, b, pack_s(ms, w1, 0), disp, 0), false));
                }
            } else if k0 == OpKind::Memory && is_imm_kind(k1) {
                let w = mem_width(ins)?;
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((
                    make(
                        Kind::MovMI,
                        0,
                        b,
                        pack_s(ms, w, 0),
                        disp,
                        ins.immediate(1) as u32,
                    ),
                    false,
                ));
            }
        }
        Movzx | Movsx => {
            let (r0, w0) = gpr_low(ins.op0_register())?;
            if w0 != 4 {
                return None;
            }
            if k1 == OpKind::Register {
                let (r1, w1) = gpr_low(ins.op1_register())?;
                if matches!(w1, 1 | 2) {
                    let kind = if op == Movzx {
                        Kind::MovzxRR
                    } else {
                        Kind::MovsxRR
                    };
                    return Some((make(kind, r0, r1, width_code(w1) << 3, 0, 0), false));
                }
            } else if k1 == OpKind::Memory {
                let w1 = mem_width(ins)?;
                if matches!(w1, 1 | 2) {
                    let (b, ms, disp) = encode_mem(ins, false)?;
                    let kind = if op == Movzx {
                        Kind::MovzxRM
                    } else {
                        Kind::MovsxRM
                    };
                    return Some((make(kind, r0, b, pack_s(ms, w1, 0), disp, 0), false));
                }
            }
        }
        Lea => {
            let (r0, w0) = gpr_low(ins.op0_register())?;
            if w0 == 4 && k1 == OpKind::Memory {
                let (b, ms, disp) = encode_mem(ins, true)?;
                return Some((make(Kind::Lea, r0, b, ms, disp, 0), false));
            }
        }
        Push if ins.stack_pointer_increment() == -4 => {
            if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                if w0 == 4 {
                    return Some((make(Kind::PushR, r0, 0, 0, 0, 0), false));
                }
            } else if is_imm_kind(k0) {
                return Some((
                    make(Kind::PushI, 0, 0, 0, 0, ins.immediate(0) as u32),
                    false,
                ));
            } else if k0 == OpKind::Memory && mem_width(ins)? == 4 {
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(Kind::PushM, 0, b, ms, disp, 0), false));
            }
        }
        Pop if ins.stack_pointer_increment() == 4 => {
            if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                if w0 == 4 {
                    return Some((make(Kind::PopR, r0, 0, 0, 0, 0), false));
                }
            } else if k0 == OpKind::Memory && mem_width(ins)? == 4 {
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(Kind::PopM, 0, b, ms, disp, 0), false));
            }
        }
        Inc | Dec => {
            let kind_r = if op == Inc { Kind::IncR } else { Kind::DecR };
            let kind_m = if op == Inc { Kind::IncM } else { Kind::DecM };
            if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                return Some((make(kind_r, r0, 0, width_code(w0) << 3, 0, 0), false));
            } else if k0 == OpKind::Memory {
                let w = mem_width(ins)?;
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(kind_m, 0, b, pack_s(ms, w, 0), disp, 0), false));
            }
        }
        Neg | Not => {
            if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                let kind = if op == Neg { Kind::NegR } else { Kind::NotR };
                return Some((make(kind, r0, 0, width_code(w0) << 3, 0, 0), false));
            }
        }
        Shl | Shr | Sar => {
            let sub = match op {
                Shl => 0,
                Shr => 1,
                _ => 2,
            };
            if k0 == OpKind::Register && is_imm_kind(k1) {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                return Some((
                    make(
                        Kind::ShiftRI,
                        r0,
                        0,
                        pack_s(0, w0, sub),
                        0,
                        ins.immediate(1) as u32,
                    ),
                    false,
                ));
            } else if k0 == OpKind::Register
                && k1 == OpKind::Register
                && ins.op1_register() == Register::CL
            {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                return Some((make(Kind::ShiftRC, r0, 0, pack_s(0, w0, sub), 0, 0), false));
            } else if k0 == OpKind::Memory && is_imm_kind(k1) {
                let w = mem_width(ins)?;
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((
                    make(
                        Kind::ShiftMI,
                        0,
                        b,
                        pack_s(ms, w, sub),
                        disp,
                        ins.immediate(1) as u32,
                    ),
                    false,
                ));
            }
        }
        Div if k0 == OpKind::Register => {
            let (r, w) = gpr_low(ins.op0_register())?;
            if w == 4 {
                return Some((make(Kind::DivR, r, 0, 0, 0, 0), false));
            }
        }
        Div if k0 == OpKind::Memory && mem_width(ins)? == 4 => {
            let (b, ms, disp) = encode_mem(ins, false)?;
            return Some((make(Kind::DivM, 0, b, ms, disp, 0), false));
        }
        Imul if ins.op_count() >= 2 => {
            let (r0, w0) = gpr_low(ins.op0_register())?;
            if w0 != 4 {
                return None;
            }
            if ins.op_count() == 2 && k1 == OpKind::Register {
                let (r1, w1) = gpr_low(ins.op1_register())?;
                if w1 == 4 {
                    return Some((make(Kind::ImulRR, r0, r1, 0, 0, 0), false));
                }
            } else if ins.op_count() == 2 && k1 == OpKind::Memory && mem_width(ins)? == 4 {
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(Kind::ImulRM, r0, b, ms, disp, 0), false));
            } else if ins.op_count() == 3 && k1 == OpKind::Register && is_imm_kind(ins.op2_kind()) {
                let (r1, w1) = gpr_low(ins.op1_register())?;
                if w1 == 4 {
                    return Some((
                        make(Kind::ImulRRI, r0, r1, 0, 0, ins.immediate(2) as u32),
                        false,
                    ));
                }
            }
        }
        Seto | Setno | Setb | Setae | Sete | Setne | Setbe | Seta | Sets | Setns | Setp | Setnp
        | Setl | Setge | Setle | Setg => {
            if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                if w0 == 1 {
                    let cc = cond_code(ins.condition_code())?;
                    return Some((make(Kind::SetccR, r0, 0, 0, 0, cc as u32), false));
                }
            }
        }
        Cmovo | Cmovno | Cmovb | Cmovae | Cmove | Cmovne | Cmovbe | Cmova | Cmovs | Cmovns
        | Cmovp | Cmovnp | Cmovl | Cmovge | Cmovle | Cmovg => {
            let (r0, w0) = gpr_low(ins.op0_register())?;
            let cc = cond_code(ins.condition_code())?;
            if w0 == 4 && k1 == OpKind::Register {
                let (r1, w1) = gpr_low(ins.op1_register())?;
                if w1 == 4 {
                    return Some((make(Kind::CmovRR, r0, r1, 0, 0, cc as u32), false));
                }
            } else if w0 == 4 && k1 == OpKind::Memory && mem_width(ins)? == 4 {
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(Kind::CmovRM, r0, b, ms, disp, cc as u32), false));
            }
        }
        Jmp if !ins.is_jmp_far() && !ins.is_jmp_far_indirect() => {
            if k0 == OpKind::NearBranch32 {
                return Some((make(Kind::JmpRel, 0, 0, 0, ins.near_branch32(), 0), true));
            } else if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                if w0 == 4 {
                    return Some((make(Kind::JmpInd, r0, NO_REG, 0, 0, 0), true));
                }
            } else if k0 == OpKind::Memory && mem_width(ins)? == 4 {
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(Kind::JmpInd, NO_REG, b, ms, disp, 0), true));
            }
        }
        Call if ins.stack_pointer_increment() == -4
            && !ins.is_call_far()
            && !ins.is_call_far_indirect() =>
        {
            if k0 == OpKind::NearBranch32 {
                return Some((make(Kind::CallRel, 0, 0, 0, ins.near_branch32(), 0), true));
            } else if k0 == OpKind::Register {
                let (r0, w0) = gpr_low(ins.op0_register())?;
                if w0 == 4 {
                    return Some((make(Kind::CallInd, r0, NO_REG, 0, 0, 0), true));
                }
            } else if k0 == OpKind::Memory && mem_width(ins)? == 4 {
                let (b, ms, disp) = encode_mem(ins, false)?;
                return Some((make(Kind::CallInd, NO_REG, b, ms, disp, 0), true));
            }
        }
        Ret if matches!(
            ins.code(),
            iced_x86::Code::Retnd | iced_x86::Code::Retnd_imm16
        ) =>
        {
            let imm = if ins.op_count() == 1 {
                ins.immediate16() as u32
            } else {
                0
            };
            return Some((make(Kind::Ret, 0, 0, 0, 0, imm), true));
        }
        _ => {
            if let Some(sub) = alu_sub(op) {
                if k0 == OpKind::Register && k1 == OpKind::Register {
                    let (r0, w0) = gpr_low(ins.op0_register())?;
                    let (r1, w1) = gpr_low(ins.op1_register())?;
                    if w0 == w1 {
                        return Some((make(Kind::AluRR, r0, r1, pack_s(0, w0, sub), 0, 0), false));
                    }
                } else if k0 == OpKind::Register && is_imm_kind(k1) {
                    // FNSTSW AX followed by TEST AH,imm8 is common in
                    // x87 comparison loops. Keep the parent GPR index.
                    let reg = ins.op0_register();
                    if matches!(
                        reg,
                        Register::AH | Register::BH | Register::CH | Register::DH
                    ) {
                        let r = reg.full_register32().number() as u8;
                        return Some((
                            make(
                                Kind::AluHighI,
                                r,
                                0,
                                pack_s(0, 1, sub),
                                0,
                                ins.immediate8().into(),
                            ),
                            false,
                        ));
                    }
                    let (r0, w0) = gpr_low(reg)?;
                    return Some((
                        make(
                            Kind::AluRI,
                            r0,
                            0,
                            pack_s(0, w0, sub),
                            0,
                            ins.immediate(1) as u32,
                        ),
                        false,
                    ));
                } else if k0 == OpKind::Register && k1 == OpKind::Memory {
                    let (r0, w0) = gpr_low(ins.op0_register())?;
                    let (b, ms, disp) = encode_mem(ins, false)?;
                    if mem_width(ins)? == w0 {
                        return Some((
                            make(Kind::AluRM, r0, b, pack_s(ms, w0, sub), disp, 0),
                            false,
                        ));
                    }
                } else if k0 == OpKind::Memory && k1 == OpKind::Register {
                    let (r1, w1) = gpr_low(ins.op1_register())?;
                    let (b, ms, disp) = encode_mem(ins, false)?;
                    if mem_width(ins)? == w1 {
                        return Some((
                            make(Kind::AluMR, r1, b, pack_s(ms, w1, sub), disp, 0),
                            false,
                        ));
                    }
                } else if k0 == OpKind::Memory && is_imm_kind(k1) {
                    let w = mem_width(ins)?;
                    let (b, ms, disp) = encode_mem(ins, false)?;
                    return Some((
                        make(
                            Kind::AluMI,
                            0,
                            b,
                            pack_s(ms, w, sub),
                            disp,
                            ins.immediate(1) as u32,
                        ),
                        false,
                    ));
                }
            }
        }
    }
    None
}

fn lower_x87(ins: &Instruction) -> Option<(Op, bool)> {
    use Mnemonic::*;
    let op = ins.mnemonic();
    let k0 = ins.op0_kind();
    let size = ins.memory_size().size();
    let make = |k, r, b, s, disp, imm| Op {
        k,
        r,
        b,
        s,
        disp,
        imm,
    };
    match op {
        Fxch | Ffree => {
            let k = if op == Ffree { Kind::Ffree } else { Kind::Fxch };
            let slot = ins.op_register(ins.op_count() - 1).number() as u8;
            Some((make(k, slot, 0, 0, 0, 0), false))
        }
        Fchs => Some((make(Kind::Fchs, 0, 0, 0, 0, 0), false)),
        Fabs => Some((make(Kind::Fabs, 0, 0, 0, 0, 0), false)),
        Fsqrt => Some((make(Kind::Fsqrt, 0, 0, 0, 0, 0), false)),
        Fldz => Some((make(Kind::Fldz, 0, 0, 0, 0, 0), false)),
        Fld1 => Some((make(Kind::Fld1, 0, 0, 0, 0, 0), false)),
        Fnstsw if k0 == OpKind::Register && ins.op0_register() == Register::AX => {
            Some((make(Kind::FnstswAx, 0, 0, 0, 0, 0), false))
        }
        Fld if k0 == OpKind::Memory && matches!(size, 4 | 8) => {
            let (b, ms, disp) = encode_mem(ins, false)?;
            let k = if size == 4 {
                Kind::FldM32
            } else {
                Kind::FldM64
            };
            Some((make(k, 0, b, ms, disp, 0), false))
        }
        Fld if k0 == OpKind::Register => Some((
            make(Kind::FldSt, ins.op0_register().number() as u8, 0, 0, 0, 0),
            false,
        )),
        Fild if k0 == OpKind::Memory && matches!(size, 4 | 8) => {
            let (b, ms, disp) = encode_mem(ins, false)?;
            let k = if size == 4 {
                Kind::FildM32
            } else {
                Kind::FildM64
            };
            Some((make(k, 0, b, ms, disp, 0), false))
        }
        Fst | Fstp if k0 == OpKind::Memory && (size == 4 || (op == Fstp && size == 8)) => {
            let (b, ms, disp) = encode_mem(ins, false)?;
            let k = if size == 8 {
                Kind::FstpM64
            } else if op == Fstp {
                Kind::FstpM32
            } else {
                Kind::FstM32
            };
            Some((make(k, 0, b, ms, disp, 0), false))
        }
        Fst | Fstp if k0 == OpKind::Register => {
            let k = if op == Fstp {
                Kind::FstpSt
            } else {
                Kind::FstSt
            };
            Some((
                make(k, ins.op0_register().number() as u8, 0, 0, 0, 0),
                false,
            ))
        }
        Fcom | Fcomp if k0 == OpKind::Memory && matches!(size, 4 | 8) => {
            let (b, ms, disp) = encode_mem(ins, false)?;
            let pop = u8::from(op == Fcomp);
            let k = if size == 8 {
                Kind::FcomM64
            } else {
                Kind::FcomM32
            };
            Some((make(k, pop, b, ms, disp, 0), false))
        }
        // Like Cpu::float, unordered NaNs set C0/C2/C3. Both stack
        // operands must be valid before changing TOP or condition codes.
        Fcompp | Fucompp => Some((make(Kind::FcomSt, 2, 1, 0, 0, 0), false)),
        Fcom | Fcomp | Fucom | Fucomp if k0 == OpKind::Register => {
            let src = ins.op_register(ins.op_count() - 1).number() as u8;
            Some((
                make(
                    Kind::FcomSt,
                    u8::from(matches!(op, Fcomp | Fucomp)),
                    src,
                    0,
                    0,
                    0,
                ),
                false,
            ))
        }
        Fadd | Faddp | Fsub | Fsubp | Fsubr | Fsubrp | Fmul | Fmulp | Fdiv | Fdivp => {
            let sub = match op {
                Fadd | Faddp => 0,
                Fsub | Fsubp => 1,
                Fmul | Fmulp => 2,
                Fdiv | Fdivp => 3,
                _ => 4, // FSUBR and FSUBRP subtract the destination from the source.
            };
            if k0 == OpKind::Memory && matches!(size, 4 | 8) {
                let (b, ms, disp) = encode_mem(ins, false)?;
                let kind = if size == 8 {
                    Kind::FopM64
                } else {
                    Kind::FopM32
                };
                return Some((make(kind, 0, b, ms | (sub << 5), disp, 0), false));
            }
            if k0 != OpKind::Register {
                return None;
            }
            let pop = u8::from(matches!(op, Faddp | Fsubp | Fsubrp | Fmulp | Fdivp));
            let dest = ins.op0_register().number() as u8;
            let src = ins.op_register(ins.op_count() - 1).number() as u8;
            Some((
                make(Kind::FopSt, dest, src, pack_s(pop, 4, sub), 0, 0),
                false,
            ))
        }
        _ => None,
    }
}

#[inline(always)]
fn hash_ip(ip: u32) -> usize {
    (ip.wrapping_mul(0x9e37_79b1) >> (32 - TABLE_LEN.ilog2())) as usize
}

impl BlockInterpreter {
    fn reset_cache(&mut self, code_gen: u64) {
        self.epoch = self.epoch.wrapping_add(1);
        self.blocks.clear();
        self.fallbacks.clear();
        self.table.fill((0, UNLINKED));
        self.code_gen = code_gen;
    }

    #[inline(always)]
    fn lookup(&self, ip: u32) -> Option<usize> {
        let mut idx = hash_ip(ip);
        loop {
            let (k, v) = self.table[idx];
            if v == UNLINKED {
                return None;
            }
            if k == ip {
                return Some(v as usize);
            }
            idx = (idx + 1) & (TABLE_LEN - 1);
        }
    }

    fn insert(&mut self, ip: u32, block_id: usize) {
        let mut idx = hash_ip(ip);
        while self.table[idx].1 != UNLINKED {
            idx = (idx + 1) & (TABLE_LEN - 1);
        }
        self.table[idx] = (ip, block_id as u32);
    }

    fn compile(&mut self, mem: &Memory, start_ip: u32, thunk_limit: u32) -> Result<(usize, bool)> {
        let mut did_reset = false;
        if self.blocks.len() >= self.block_limit {
            self.reset_cache(mem.code_gen());
            did_reset = true;
        }
        let mut ops = Vec::with_capacity(16);
        let mut ips = Vec::with_capacity(17);
        let mut ip = start_ip;
        let page = start_ip >> 12;
        while ops.len() < MAX_BLOCK_OPS {
            if ip >= thunk_limit {
                break;
            }
            let data = match mem.fetch(ip) {
                Ok(d) => d,
                Err(e) => {
                    if ops.is_empty() {
                        return Err(format!("EIP={ip:#010x}: {e}"));
                    }
                    break;
                }
            };
            let ins = Decoder::with_ip(32, data, ip as u64, DecoderOptions::NONE).decode();
            ips.push(ip);
            let next_ip = ins.next_ip32();
            if let Some((op, term)) = lower_fast(&ins, data) {
                ops.push(op);
                ip = next_ip;
                if term {
                    break;
                }
            } else {
                let fb_idx = self.fallbacks.len() as u32;
                self.fallbacks.push(FallbackEntry {
                    ins,
                    policy: rollback(&ins, data[0]),
                });
                let term = is_term_mnemonic(&ins);
                ops.push(Op {
                    k: if term {
                        Kind::FallbackTerm
                    } else {
                        Kind::Fallback
                    },
                    r: 0,
                    b: 0,
                    s: 0,
                    disp: 0,
                    imm: fb_idx,
                });
                ip = next_ip;
                if term {
                    break;
                }
            }
            if (ip >> 12) != page {
                break;
            }
        }
        ips.push(ip);
        if let Some(last) = ops.last() {
            if !matches!(
                last.k,
                Kind::JmpRel
                    | Kind::JmpInd
                    | Kind::JccRel
                    | Kind::CountBranch
                    | Kind::CallRel
                    | Kind::CallInd
                    | Kind::Ret
                    | Kind::RepMovs
                    | Kind::RepStos
                    | Kind::FallbackTerm
            ) {
                ips.push(ip);
                ops.push(Op {
                    k: Kind::BlockEnd,
                    r: 0,
                    b: 0,
                    s: 0,
                    disp: ip,
                    imm: 0,
                });
            }
        }
        let id = self.blocks.len();
        self.blocks.push(Block {
            ops,
            ips,
            taken_link: UNLINKED,
            fall_link: UNLINKED,
            #[cfg(target_arch = "wasm32")]
            indirect_targets: [UNLINKED; 3],
        });
        self.insert(start_ip, id);
        Ok((id, did_reset))
    }

    #[inline(always)]
    fn get_or_compile(&mut self, mem: &Memory, ip: u32, thunk_limit: u32) -> Result<(usize, bool)> {
        if let Some(id) = self.lookup(ip) {
            return Ok((id, false));
        }
        self.compile(mem, ip, thunk_limit)
    }
}

impl CpuBackend for BlockInterpreter {
    fn step(&mut self, cpu: &mut Cpu, mem: &mut Memory) -> Result<()> {
        super::Interpreter.step(cpu, mem)
    }

    fn run_blocks(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        thunk_limit: u32,
    ) -> Result<u32> {
        if budget == 0 || cpu.eip >= thunk_limit {
            return Ok(0);
        }
        let n = self.execute_blocks(
            cpu,
            mem,
            budget,
            thunk_limit,
            None,
            None::<fn(usize, u32, &Block) -> bool>,
        )?;
        if n != 0 {
            return Ok(n);
        }
        self.step(cpu, mem)?;
        Ok(1)
    }
}

impl BlockInterpreter {
    // The JIT may follow cached interpreter links until a hot successor,
    // but must return before resetting the cache or
    // retrying a fault. Share a single checked micro-op loop across both tiers.
    fn execute_blocks<F: FnMut(usize, u32, &Block) -> bool>(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        thunk_limit: u32,
        entry: Option<(usize, bool)>,
        mut stop_before: Option<F>,
    ) -> Result<u32> {
        if budget == 0 {
            return Ok(0);
        }
        if mem.code_gen() != self.code_gen {
            self.reset_cache(mem.code_gen());
        }
        let mut ran = 0u32;
        let mut lflags = LazyFlags::empty();
        // A JIT miss already looked up this block in the current generation.
        let (mut cur, eager_tiering) = match entry {
            Some(pair) => pair,
            None => (self.get_or_compile(mem, cpu.eip, thunk_limit)?.0, false),
        };
        let mut gen = self.code_gen;
        'outer: while ran < budget {
            // Profile loop headers and call destinations, not arbitrary
            // fall-throughs, returns, or suffixes after a side exit.
            let mut candidate = false;
            let max_ops = (budget - ran) as usize;
            // Borrow the decoded stream once. Only control transfers, faults
            // and invalidation need IPs. Ordinary ops do not touch the IP array.
            let block = &mut self.blocks[cur];
            let ops_len = block.ops.len();
            let count = max_ops.min(ops_len);
            let mut next_cur: Option<usize> = None;
            let mut link_taken = false;
            let mut link_fall = false;
            let mut finished_early = count < ops_len;
            let mut stop_outer = false;

            for (idx, &op) in block.ops[..count].iter().enumerate() {
                let mut wrote_mem = false;
                let res: Result<()> = match op.k {
                    Kind::Nop => Ok(()),
                    Kind::Xlat => {
                        let addr = cpu.regs[super::EBX].wrapping_add(cpu.regs[EAX] & 255);
                        mem.read_u8(addr)
                            .map(|v| write_gpr(&mut cpu.regs, EAX, 1, v as u32))
                    }
                    Kind::Carry => {
                        lflags.flush(&mut cpu.eflags);
                        cpu.eflags = (cpu.eflags & !CF) | op.imm;
                        Ok(())
                    }
                    Kind::MovRR => {
                        let w = op.w();
                        let v = read_gpr(&cpu.regs, op.b as usize, w);
                        write_gpr(&mut cpu.regs, op.r as usize, w, v);
                        Ok(())
                    }
                    Kind::MovRI => {
                        write_gpr(&mut cpu.regs, op.r as usize, op.w(), op.imm);
                        Ok(())
                    }
                    Kind::Lods | Kind::Stos => {
                        let ptr = (op.b & 15) as usize;
                        let addr = cpu.regs[ptr];
                        let w = op.w();
                        let result = if matches!(op.k, Kind::Lods) {
                            load_w(mem, addr, w).map(|v| write_gpr(&mut cpu.regs, EAX, w, v))
                        } else {
                            wrote_mem = true;
                            store_w(mem, addr, w, cpu.regs[EAX])
                        };
                        result.inspect(|()| {
                            cpu.regs[ptr] = if cpu.eflags & DF == 0 {
                                addr.wrapping_add(w as u32)
                            } else {
                                addr.wrapping_sub(w as u32)
                            };
                        })
                    }
                    Kind::MovRM => {
                        let w = op.w();
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        load_w(mem, ea, w).map(|v| write_gpr(&mut cpu.regs, op.r as usize, w, v))
                    }
                    Kind::MovMR => {
                        wrote_mem = true;
                        let w = op.w();
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        let v = read_gpr(&cpu.regs, op.r as usize, w);
                        store_w(mem, ea, w, v)
                    }
                    Kind::MovMI => {
                        wrote_mem = true;
                        let w = op.w();
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        store_w(mem, ea, w, op.imm)
                    }
                    Kind::MovzxRR => {
                        cpu.regs[op.r as usize] = read_gpr(&cpu.regs, op.b as usize, op.w());
                        Ok(())
                    }
                    Kind::MovzxRM => {
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        load_w(mem, ea, op.w()).map(|v| cpu.regs[op.r as usize] = v)
                    }
                    Kind::MovsxRR => {
                        let w = op.w();
                        cpu.regs[op.r as usize] =
                            signed(read_gpr(&cpu.regs, op.b as usize, w), w) as u32;
                        Ok(())
                    }
                    Kind::MovsxRM => {
                        let w = op.w();
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        load_w(mem, ea, w).map(|v| cpu.regs[op.r as usize] = signed(v, w) as u32)
                    }
                    Kind::Lea => {
                        cpu.regs[op.r as usize] = op.ea(&cpu.regs, 0);
                        Ok(())
                    }
                    Kind::PushR => {
                        wrote_mem = true;
                        let v = cpu.regs[op.r as usize];
                        let sp = cpu.regs[ESP].wrapping_sub(4);
                        mem.write_u32(sp, v).inspect(|()| cpu.regs[ESP] = sp)
                    }
                    Kind::PushI => {
                        wrote_mem = true;
                        let sp = cpu.regs[ESP].wrapping_sub(4);
                        mem.write_u32(sp, op.imm).inspect(|()| cpu.regs[ESP] = sp)
                    }
                    Kind::PushM => {
                        wrote_mem = true;
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        mem.read_u32(ea).and_then(|v| {
                            let sp = cpu.regs[ESP].wrapping_sub(4);
                            mem.write_u32(sp, v).inspect(|()| cpu.regs[ESP] = sp)
                        })
                    }
                    Kind::PopR => mem.read_u32(cpu.regs[ESP]).map(|v| {
                        cpu.regs[ESP] = cpu.regs[ESP].wrapping_add(4);
                        cpu.regs[op.r as usize] = v;
                    }),
                    Kind::PopM => {
                        wrote_mem = true;
                        mem.read_u32(cpu.regs[ESP]).and_then(|v| {
                            // POP [esp+...] addresses the destination with the advanced ESP.
                            let old = cpu.regs[ESP];
                            cpu.regs[ESP] = old.wrapping_add(4);
                            let ea = op.ea(&cpu.regs, cpu.fs_base);
                            mem.write_u32(ea, v).inspect_err(|_| cpu.regs[ESP] = old)
                        })
                    }
                    Kind::Leave => {
                        let bp = cpu.regs[EBP];
                        mem.read_u32(bp).map(|saved| {
                            cpu.regs[ESP] = bp.wrapping_add(4);
                            cpu.regs[EBP] = saved;
                        })
                    }
                    Kind::AluRR => {
                        let w = op.w();
                        let sub = op.sub();
                        let a = read_gpr(&cpu.regs, op.r as usize, w);
                        let b = read_gpr(&cpu.regs, op.b as usize, w);
                        let v = lflags.record_alu(&mut cpu.eflags, sub, w, a, b);
                        if sub != 2 && sub != 6 {
                            write_gpr(&mut cpu.regs, op.r as usize, w, v);
                        }
                        Ok(())
                    }
                    Kind::AluHighI => {
                        let reg = &mut cpu.regs[op.r as usize];
                        let sub = op.sub();
                        let lhs = (*reg >> 8) & 0xff;
                        let v = lflags.record_alu(&mut cpu.eflags, sub, 1, lhs, op.imm);
                        if !matches!(sub, 2 | 6) {
                            *reg = (*reg & !0xff00) | ((v & 0xff) << 8);
                        }
                        Ok(())
                    }
                    Kind::AluRI => {
                        let w = op.w();
                        let sub = op.sub();
                        let a = read_gpr(&cpu.regs, op.r as usize, w);
                        let v = lflags.record_alu(&mut cpu.eflags, sub, w, a, op.imm);
                        if sub != 2 && sub != 6 {
                            write_gpr(&mut cpu.regs, op.r as usize, w, v);
                        }
                        Ok(())
                    }
                    Kind::AluRM => {
                        let w = op.w();
                        let sub = op.sub();
                        let a = read_gpr(&cpu.regs, op.r as usize, w);
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        load_w(mem, ea, w).map(|b| {
                            let v = lflags.record_alu(&mut cpu.eflags, sub, w, a, b);
                            if sub != 2 && sub != 6 {
                                write_gpr(&mut cpu.regs, op.r as usize, w, v);
                            }
                        })
                    }
                    Kind::AluMR | Kind::AluMI => {
                        let w = op.w();
                        let sub = op.sub();
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        load_w(mem, ea, w).and_then(|a| {
                            let b = if matches!(op.k, Kind::AluMR) {
                                read_gpr(&cpu.regs, op.r as usize, w)
                            } else {
                                op.imm
                            };
                            // A failed RMW must preserve the flags of the
                            // preceding instruction, including a pending AF.
                            let (mut next, mut flags) = (lflags, cpu.eflags);
                            let v = next.record_alu(&mut flags, sub, w, a, b);
                            if sub != 2 && sub != 6 {
                                store_w(mem, ea, w, v)?;
                                wrote_mem = true;
                            }
                            lflags = next;
                            cpu.eflags = flags;
                            Ok(())
                        })
                    }
                    Kind::IncR | Kind::DecR => {
                        let w = op.w();
                        let m = width_mask(w);
                        let a = read_gpr(&cpu.regs, op.r as usize, w);
                        let saved_cf = lflags.cf(cpu.eflags);
                        let res = if matches!(op.k, Kind::IncR) {
                            a.wrapping_add(1) & m
                        } else {
                            a.wrapping_sub(1) & m
                        };
                        lflags = LazyFlags {
                            op: if matches!(op.k, Kind::IncR) {
                                FlagOp::Inc
                            } else {
                                FlagOp::Dec
                            },
                            width: w as u8,
                            saved_cf,
                            lhs: a,
                            rhs: 1,
                            res,
                        };
                        write_gpr(&mut cpu.regs, op.r as usize, w, res);
                        Ok(())
                    }
                    Kind::IncM | Kind::DecM => {
                        wrote_mem = true;
                        let w = op.w();
                        let m = width_mask(w);
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        load_w(mem, ea, w).and_then(|a| {
                            let saved_cf = lflags.cf(cpu.eflags);
                            let inc = matches!(op.k, Kind::IncM);
                            let res = if inc {
                                a.wrapping_add(1) & m
                            } else {
                                a.wrapping_sub(1) & m
                            };
                            store_w(mem, ea, w, res)?;
                            lflags = LazyFlags {
                                op: if inc { FlagOp::Inc } else { FlagOp::Dec },
                                width: w as u8,
                                saved_cf,
                                lhs: a,
                                rhs: 1,
                                res,
                            };
                            Ok(())
                        })
                    }
                    Kind::ShiftRI | Kind::ShiftRC => {
                        let w = op.w();
                        let n = if matches!(op.k, Kind::ShiftRI) {
                            op.imm
                        } else {
                            cpu.regs[ECX]
                        };
                        if n & 31 != 0 {
                            lflags.flush(&mut cpu.eflags);
                            let a = read_gpr(&cpu.regs, op.r as usize, w);
                            let v = shift_fast(&mut cpu.eflags, op.sub(), w, a, n);
                            write_gpr(&mut cpu.regs, op.r as usize, w, v);
                        }
                        Ok(())
                    }
                    Kind::ShiftMI => {
                        wrote_mem = true;
                        let w = op.w();
                        if op.imm & 31 != 0 {
                            lflags.flush(&mut cpu.eflags);
                            let ea = op.ea(&cpu.regs, cpu.fs_base);
                            load_w(mem, ea, w).and_then(|a| {
                                let mut flags = cpu.eflags;
                                let v = shift_fast(&mut flags, op.sub(), w, a, op.imm);
                                store_w(mem, ea, w, v).inspect(|_| cpu.eflags = flags)
                            })
                        } else {
                            Ok(())
                        }
                    }
                    Kind::DivR | Kind::DivM => {
                        let divisor = if matches!(op.k, Kind::DivR) {
                            Ok(cpu.regs[op.r as usize])
                        } else {
                            mem.read_u32(op.ea(&cpu.regs, cpu.fs_base))
                        };
                        divisor.and_then(|d| {
                            if cpu.regs[EDX] >= d {
                                // Return the committed prefix and retry at the exact
                                // DIV to raise #DE through the reference interpreter.
                                return Err("DIV needs precise exception".into());
                            }
                            let n = (u64::from(cpu.regs[EDX]) << 32) | u64::from(cpu.regs[EAX]);
                            cpu.regs[EAX] = (n / u64::from(d)) as u32;
                            cpu.regs[EDX] = (n % u64::from(d)) as u32;
                            Ok(())
                        })
                    }
                    Kind::ImulRR | Kind::ImulRM | Kind::ImulRRI => {
                        lflags.flush(&mut cpu.eflags);
                        let pair: Result<(u32, u32)> = match op.k {
                            Kind::ImulRR => Ok((cpu.regs[op.r as usize], cpu.regs[op.b as usize])),
                            Kind::ImulRRI => Ok((cpu.regs[op.b as usize], op.imm)),
                            _ => {
                                let ea = op.ea(&cpu.regs, cpu.fs_base);
                                mem.read_u32(ea).map(|b| (cpu.regs[op.r as usize], b))
                            }
                        };
                        pair.map(|(a, b)| cpu.regs[op.r as usize] = cpu.imul(a, b, 4))
                    }
                    Kind::NegR => {
                        let w = op.w();
                        let a = read_gpr(&cpu.regs, op.r as usize, w);
                        let v = lflags.record_alu(&mut cpu.eflags, 1, w, 0, a);
                        write_gpr(&mut cpu.regs, op.r as usize, w, v);
                        Ok(())
                    }
                    Kind::NotR => {
                        let w = op.w();
                        let v = !read_gpr(&cpu.regs, op.r as usize, w);
                        write_gpr(&mut cpu.regs, op.r as usize, w, v);
                        Ok(())
                    }
                    Kind::Cdq => {
                        cpu.regs[EDX] = ((cpu.regs[EAX] as i32) >> 31) as u32;
                        Ok(())
                    }
                    Kind::SetccR => {
                        let v = lflags.cond(cpu.eflags, op.imm as u8) as u32;
                        write_gpr(&mut cpu.regs, op.r as usize, 1, v);
                        Ok(())
                    }
                    Kind::CmovRR => {
                        let v = cpu.regs[op.b as usize];
                        if lflags.cond(cpu.eflags, op.imm as u8) {
                            cpu.regs[op.r as usize] = v;
                        }
                        Ok(())
                    }
                    Kind::CmovRM => {
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        mem.read_u32(ea).map(|v| {
                            if lflags.cond(cpu.eflags, op.imm as u8) {
                                cpu.regs[op.r as usize] = v;
                            }
                        })
                    }
                    Kind::FldM32 => {
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        mem.read_u32(ea)
                            .and_then(|bits| cpu.fpu.push(f32::from_bits(bits) as f64))
                    }
                    Kind::FldM64 => {
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        mem.bytes(ea, 8)
                            .and_then(|b| cpu.fpu.push(f64::from_le_bytes(b.try_into().unwrap())))
                    }
                    Kind::FldSt => cpu.fpu.get(op.r as usize).and_then(|v| cpu.fpu.push(v)),
                    Kind::Fldz => cpu.fpu.push(0.0),
                    Kind::Fld1 => cpu.fpu.push(1.0),
                    Kind::FildM32 => {
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        mem.read_u32(ea).and_then(|v| cpu.fpu.push(v as i32 as f64))
                    }
                    Kind::FildM64 => {
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        mem.bytes(ea, 8).and_then(|b| {
                            cpu.fpu
                                .push(i64::from_le_bytes(b.try_into().unwrap()) as f64)
                        })
                    }
                    Kind::FstM32 | Kind::FstpM32 => {
                        wrote_mem = true;
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        cpu.fpu.get(0).and_then(|v| {
                            mem.write_u32(ea, (v as f32).to_bits()).inspect(|()| {
                                if matches!(op.k, Kind::FstpM32) {
                                    cpu.fpu.pop();
                                }
                            })
                        })
                    }
                    Kind::FstpM64 => {
                        wrote_mem = true;
                        let ea = op.ea(&cpu.regs, cpu.fs_base);
                        cpu.fpu.get(0).and_then(|v| {
                            mem.write(ea, &v.to_le_bytes()).inspect(|()| cpu.fpu.pop())
                        })
                    }
                    Kind::FstSt | Kind::FstpSt => cpu.fpu.get(0).map(|v| {
                        cpu.fpu.set(op.r as usize, v);
                        if matches!(op.k, Kind::FstpSt) {
                            cpu.fpu.pop();
                        }
                    }),
                    Kind::FopM32 | Kind::FopM64 | Kind::FopSt => {
                        let dest = op.r as usize;
                        cpu.fpu.get(dest).and_then(|a| {
                            op.x87_operand(cpu, mem).map(|b| {
                                cpu.fpu.set(
                                    dest,
                                    match op.sub() {
                                        0 => a + b,
                                        1 => a - b,
                                        2 => a * b,
                                        3 => a / b,
                                        _ => b - a,
                                    },
                                );
                                if matches!(op.k, Kind::FopSt) && op.s & 1 != 0 {
                                    cpu.fpu.pop();
                                }
                            })
                        })
                    }
                    Kind::Fxch => {
                        let n = op.r as usize;
                        cpu.fpu.get(0).and_then(|a| {
                            cpu.fpu.get(n).map(|b| {
                                cpu.fpu.set(0, b);
                                cpu.fpu.set(n, a);
                            })
                        })
                    }
                    Kind::Ffree => {
                        cpu.fpu.valid &= !(1 << cpu.fpu.idx(op.r as usize));
                        Ok(())
                    }
                    Kind::Fchs | Kind::Fabs | Kind::Fsqrt => cpu.fpu.get(0).map(|v| {
                        cpu.fpu.status &= !0x400;
                        cpu.fpu.set(
                            0,
                            match op.k {
                                Kind::Fchs => -v,
                                Kind::Fabs => v.abs(),
                                _ => v.sqrt(),
                            },
                        );
                    }),
                    Kind::FcomM32 | Kind::FcomM64 | Kind::FcomSt => cpu.fpu.get(0).and_then(|a| {
                        op.x87_operand(cpu, mem).map(|b| {
                            cpu.fpu.status = (cpu.fpu.status & !0x4700)
                                | if a.is_nan() || b.is_nan() {
                                    0x4500
                                } else if a == b {
                                    0x4000
                                } else if a < b {
                                    0x100
                                } else {
                                    0
                                };
                            for _ in 0..op.r {
                                cpu.fpu.pop();
                            }
                        })
                    }),
                    Kind::FnstswAx => {
                        cpu.regs[EAX] = (cpu.regs[EAX] & !0xffff) | cpu.fpu.status as u32;
                        Ok(())
                    }
                    Kind::Fallback | Kind::FallbackTerm => {
                        wrote_mem = true;
                        lflags.flush(&mut cpu.eflags);
                        let fb = &self.fallbacks[op.imm as usize];
                        cpu.eip = block.ips[idx];
                        let r = match fb.policy {
                            Rollback::Step => break 'outer,
                            Rollback::Float => {
                                let old = cpu.fpu.clone();
                                cpu.eip = fb.ins.next_ip32();
                                cpu.float(mem, &fb.ins).inspect_err(|_| cpu.fpu = old)
                            }
                            Rollback::Flags => {
                                let old = cpu.eflags;
                                cpu.execute(mem, &fb.ins).inspect_err(|_| cpu.eflags = old)
                            }
                            Rollback::Full => {
                                let mut next = cpu.clone();
                                next.execute(mem, &fb.ins).inspect(|()| *cpu = next)
                            }
                        };
                        if matches!(op.k, Kind::FallbackTerm) {
                            finished_early = false;
                            if cpu.eip >= thunk_limit {
                                stop_outer = true;
                            }
                        }
                        r
                    }
                    Kind::JmpRel => {
                        candidate = op.disp <= block.ips[idx];
                        cpu.eip = op.disp;
                        let link = block.taken_link;
                        if link != UNLINKED {
                            next_cur = Some(link as usize);
                        } else {
                            link_taken = true;
                        }
                        Ok(())
                    }
                    Kind::JmpInd => {
                        let target = if op.r < 8 {
                            Ok(cpu.regs[op.r as usize])
                        } else {
                            mem.read_u32(op.ea(&cpu.regs, cpu.fs_base))
                        };
                        target.map(|dest| {
                            cpu.eip = dest;
                            #[cfg(target_arch = "wasm32")]
                            {
                                Block::record_target(&mut block.indirect_targets, dest);
                            }
                        })
                    }
                    Kind::JccRel | Kind::CountBranch => {
                        let take = if matches!(op.k, Kind::JccRel) {
                            lflags.cond(cpu.eflags, op.r)
                        } else if op.r == 3 {
                            cpu.regs[ECX] == 0
                        } else {
                            cpu.regs[ECX] = cpu.regs[ECX].wrapping_sub(1);
                            cpu.regs[ECX] != 0
                                && (op.r == 0 || lflags.zf(cpu.eflags) == (op.r == 1))
                        };
                        if take {
                            candidate = op.disp <= block.ips[idx];
                            cpu.eip = op.disp;
                            let link = block.taken_link;
                            if link != UNLINKED {
                                next_cur = Some(link as usize);
                            } else {
                                link_taken = true;
                            }
                        } else {
                            cpu.eip = block.ips[idx + 1];
                            let link = block.fall_link;
                            if link != UNLINKED {
                                next_cur = Some(link as usize);
                            } else {
                                link_fall = true;
                            }
                        }
                        Ok(())
                    }
                    Kind::CallRel => {
                        candidate = eager_tiering;
                        wrote_mem = true;
                        let sp = cpu.regs[ESP].wrapping_sub(4);
                        mem.write_u32(sp, block.ips[idx + 1]).map(|()| {
                            cpu.regs[ESP] = sp;
                            cpu.eip = op.disp;
                            let link = block.taken_link;
                            if link != UNLINKED {
                                next_cur = Some(link as usize);
                            } else {
                                link_taken = true;
                            }
                        })
                    }
                    Kind::CallInd => {
                        candidate = eager_tiering;
                        wrote_mem = true;
                        let dest_res = if op.r < 8 {
                            Ok(cpu.regs[op.r as usize])
                        } else {
                            let ea = op.ea(&cpu.regs, cpu.fs_base);
                            mem.read_u32(ea)
                        };
                        dest_res.and_then(|dest| {
                            let sp = cpu.regs[ESP].wrapping_sub(4);
                            mem.write_u32(sp, block.ips[idx + 1]).map(|()| {
                                cpu.regs[ESP] = sp;
                                cpu.eip = dest;
                                #[cfg(target_arch = "wasm32")]
                                {
                                    Block::record_target(&mut block.indirect_targets, dest);
                                }
                            })
                        })
                    }
                    Kind::Ret => mem.read_u32(cpu.regs[ESP]).map(|dest| {
                        cpu.regs[ESP] = cpu.regs[ESP].wrapping_add(4 + op.imm);
                        cpu.eip = dest;
                    }),
                    Kind::BlockEnd => {
                        cpu.eip = op.disp;
                        let link = block.fall_link;
                        if link != UNLINKED {
                            next_cur = Some(link as usize);
                        } else {
                            link_fall = true;
                        }
                        Ok(())
                    }
                    Kind::RepMovs | Kind::RepStos => {
                        wrote_mem = true;
                        stop_outer = true;
                        let w = op.w();
                        let ecx = cpu.regs[ECX];
                        #[cfg(target_arch = "wasm32")]
                        if ran != 0
                            && eager_tiering
                            && matches!(op.k, Kind::RepMovs)
                            && ecx.min(budget - ran) >= jit::COPY_MIN
                            && cpu.eflags & DF == 0
                        {
                            // Stop at the first iteration, with preceding effects visible.
                            cpu.eip = block.ips[idx];
                            lflags.flush(&mut cpu.eflags);
                            return Ok(ran);
                        }
                        if ecx == 0 {
                            cpu.eip = block.ips[idx + 1];
                            ran += 1;
                            Ok(())
                        } else if cpu.eflags & DF == 0 {
                            let chunk = ecx.min((budget - ran).max(1)).min(65536);
                            let bytes = chunk as usize * w;
                            let res = if matches!(op.k, Kind::RepMovs) {
                                mem.rep_movs(cpu.regs[ESI], cpu.regs[EDI], bytes)
                            } else {
                                mem.rep_stos(cpu.regs[EDI], w, chunk as usize, cpu.regs[EAX])
                            };
                            res.and_then(|ok| {
                                if ok {
                                    if matches!(op.k, Kind::RepMovs) {
                                        cpu.regs[ESI] = cpu.regs[ESI].wrapping_add(bytes as u32);
                                    }
                                    cpu.regs[EDI] = cpu.regs[EDI].wrapping_add(bytes as u32);
                                    cpu.regs[ECX] -= chunk;
                                    ran += chunk;
                                    cpu.eip = if cpu.regs[ECX] == 0 {
                                        block.ips[idx + 1]
                                    } else {
                                        block.ips[idx]
                                    };
                                    Ok(())
                                } else {
                                    let data = mem.fetch(block.ips[idx])?;
                                    let ins = Decoder::with_ip(
                                        32,
                                        data,
                                        block.ips[idx] as u64,
                                        DecoderOptions::NONE,
                                    )
                                    .decode();
                                    lflags.flush(&mut cpu.eflags);
                                    cpu.eip = block.ips[idx];
                                    cpu.execute(mem, &ins).inspect(|()| ran += 1)
                                }
                            })
                        } else {
                            let ins = mem.fetch(block.ips[idx]).map(|data| {
                                Decoder::with_ip(
                                    32,
                                    data,
                                    block.ips[idx] as u64,
                                    DecoderOptions::NONE,
                                )
                                .decode()
                            });
                            ins.and_then(|ins| {
                                lflags.flush(&mut cpu.eflags);
                                cpu.eip = block.ips[idx];
                                cpu.execute(mem, &ins).inspect(|()| ran += 1)
                            })
                        }
                    }
                };

                if res.is_err() {
                    // Account for the committed prefix before retrying the
                    // faulting instruction on the precise single-step path.
                    lflags.flush(&mut cpu.eflags);
                    cpu.eip = block.ips[idx];
                    return Ok(ran);
                }

                if !matches!(op.k, Kind::RepMovs | Kind::RepStos | Kind::BlockEnd) {
                    ran += 1;
                }

                if wrote_mem && mem.code_gen() != gen {
                    if !matches!(
                        op.k,
                        Kind::FallbackTerm
                            | Kind::JmpRel
                            | Kind::JmpInd
                            | Kind::JccRel
                            | Kind::CountBranch
                            | Kind::CallRel
                            | Kind::CallInd
                            | Kind::Ret
                            | Kind::BlockEnd
                            | Kind::RepMovs
                            | Kind::RepStos
                    ) {
                        cpu.eip = block.ips[idx + 1];
                    }
                    lflags.flush(&mut cpu.eflags);
                    if stop_before.is_some() {
                        // Keep the old generation so the next JIT dispatch
                        // discards profiles and linked code with the decoder.
                        return Ok(ran);
                    }
                    self.reset_cache(mem.code_gen());
                    gen = self.code_gen;
                    if stop_outer || ran >= budget || cpu.eip >= thunk_limit {
                        break 'outer;
                    }
                    let Ok((id, _)) = self.get_or_compile(mem, cpu.eip, thunk_limit) else {
                        break 'outer;
                    };
                    cur = id;
                    continue 'outer;
                }

                if stop_outer {
                    break 'outer;
                }
            }

            if finished_early {
                cpu.eip = self.blocks[cur].ips[count];
                break 'outer;
            }
            if cpu.eip >= thunk_limit || ran >= budget {
                break 'outer;
            }
            if let Some(target_id) = next_cur {
                cur = target_id;
            } else {
                let target_ip = cpu.eip;
                let (target_id, did_reset) = if stop_before.is_some() {
                    // Link a cold successor immediately without a round trip
                    // through Machine. Only the outer dispatcher may evict
                    // the generation and recycle IDs.
                    if let Some(id) = self.lookup(target_ip) {
                        (id, false)
                    } else if entry.is_some() && self.blocks.len() < self.block_limit {
                        match self.compile(mem, target_ip, thunk_limit) {
                            Ok(found) => found,
                            Err(_) => break,
                        }
                    } else {
                        break;
                    }
                } else {
                    match self.get_or_compile(mem, target_ip, thunk_limit) {
                        Ok(found) => found,
                        Err(_) => break,
                    }
                };
                if !did_reset {
                    if link_taken && self.blocks[cur].taken_link == UNLINKED {
                        self.blocks[cur].taken_link = target_id as u32;
                    } else if link_fall {
                        self.blocks[cur].fall_link = target_id as u32;
                    }
                }
                cur = target_id;
            }
            if candidate
                && stop_before
                    .as_mut()
                    .is_some_and(|hook| hook(cur, budget - ran, &self.blocks[cur]))
            {
                break;
            }
        }
        lflags.flush(&mut cpu.eflags);
        Ok(ran)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::Interpreter;

    fn run_both(code: &[u8], setup: impl Fn(&mut Cpu, &mut Memory), budget: u32) -> (Cpu, Memory) {
        let mut m1 = Memory::new(8192).unwrap();
        let mut m2 = Memory::new(8192).unwrap();
        m1.protect(0, 8192, 7).unwrap();
        m2.protect(0, 8192, 7).unwrap();
        m1.write(0, code).unwrap();
        m2.write(0, code).unwrap();
        let mut c1 = Cpu::default();
        let mut c2 = Cpu::default();
        c1.regs[ESP] = 4096;
        c2.regs[ESP] = 4096;
        setup(&mut c1, &mut m1);
        setup(&mut c2, &mut m2);
        let mut block = BlockInterpreter::default();
        let mut ref_it = Interpreter;
        let ran = block
            .run_blocks(&mut c1, &mut m1, budget, 0x7eff_0000)
            .unwrap();
        for _ in 0..ran {
            if c2.eip >= code.len() as u32 {
                break;
            }
            ref_it.step(&mut c2, &mut m2).unwrap();
        }
        assert_eq!(c1.regs, c2.regs, "regs mismatch");
        assert_eq!(c1.eflags, c2.eflags, "eflags mismatch");
        assert_eq!(c1.eip, c2.eip, "eip mismatch");
        (c1, m1)
    }

    #[test]
    fn cbw_sign_extends_al_into_ax_only() {
        for (al, ax) in [(0x7f, 0x007f), (0x80, 0xff80), (0xff, 0xffff)] {
            let (cpu, _) = run_both(
                &[0x66, 0x98],
                |cpu, _| {
                    cpu.regs[EAX] = 0x1234_5600 | al;
                    cpu.eflags = 0xad7;
                },
                1,
            );
            assert_eq!(cpu.regs[EAX], 0x1234_0000 | ax);
            assert_eq!(cpu.eflags, 0xad7);
        }
    }

    #[test]
    fn jit_prefix_keeps_prior_flags_and_steps_on_failed_rmw() {
        use crate::memory::{EXEC, PAGE, READ, RW};
        for op in [
            &[0x01, 0x07][..],   // add [edi],eax
            &[0x83, 0x37, 0x01], // xor [edi],1
            &[0xff, 0x07],       // inc [edi]
            &[0xff, 0x0f],       // dec [edi]
            &[0x83, 0x17, 0x01], // adc [edi], 1 (fallback)
            &[0xc1, 0x27, 0x02], // shl [edi], 2
            &[0x8f, 0x07],       // pop [edi]
        ] {
            let mut mem = Memory::new(2 * PAGE as usize).unwrap();
            mem.protect(0, PAGE, RW | EXEC).unwrap();
            mem.protect(PAGE, PAGE, READ).unwrap();
            mem.write(0, &[0x40]).unwrap(); // INC EAX leaves a pending AF
            mem.write(1, op).unwrap();
            let mut cpu = Cpu::default();
            cpu.regs[EAX] = 15;
            cpu.regs[EDI] = PAGE;
            cpu.regs[ESP] = PAGE - 16;
            let mut expected = cpu.clone();
            Interpreter.step(&mut expected, &mut mem).unwrap();
            let mut decoder = BlockInterpreter::default();
            let n = decoder
                .execute_blocks(
                    &mut cpu,
                    &mut mem,
                    2,
                    PAGE,
                    None,
                    Some(|_, _, _: &Block| false),
                )
                .unwrap();
            assert_eq!(n, 1);
            assert_eq!(cpu.snapshot(), expected.snapshot());
            assert_eq!(mem.read_u32(PAGE).unwrap(), 0);
            assert!(Interpreter.step(&mut cpu, &mut mem).is_err());
            assert_eq!(cpu.snapshot(), expected.snapshot());
        }
    }

    #[test]
    fn jit_prefix_returns_before_fetching_modified_successor() {
        use crate::memory::{EXEC, PAGE, RW};
        let mut mem = Memory::new(PAGE as usize).unwrap();
        mem.protect(0, PAGE, RW | EXEC).unwrap();
        // Replace INC EAX at offset 7 with DEC EAX.
        mem.write(0, &[0xc6, 5, 7, 0, 0, 0, 0x48, 0x40]).unwrap();
        let mut cpu = Cpu::default();
        let mut decoder = BlockInterpreter::default();
        assert_eq!(
            decoder
                .execute_blocks(
                    &mut cpu,
                    &mut mem,
                    2,
                    PAGE,
                    None,
                    Some(|_, _, _: &Block| false)
                )
                .unwrap(),
            1
        );
        assert_eq!(cpu.eip, 7);
        assert_ne!(decoder.code_gen, mem.code_gen());
        decoder.run_blocks(&mut cpu, &mut mem, 1, PAGE).unwrap();
        assert_eq!(cpu.regs[EAX], u32::MAX);
    }

    #[test]
    fn logic_preserves_pending_auxiliary_carry() {
        // INC followed by two logic ops, with AF being set or cleared.
        for (before, flags, after) in [(15, 0, AF), (16, AF, 0)] {
            let (c, _) = run_both(
                &[0x40, 0x31, 0xda, 0x85, 0xc0],
                |c, _| {
                    c.regs[EAX] = before;
                    c.eflags |= flags;
                },
                3,
            );
            assert_eq!(c.eflags & AF, after);
        }
    }

    #[test]
    fn lazy_flags_and_inc_preserve_cf() {
        // add al, 0x80 (sets CF=1, OF=1, SF=0, ZF=1); inc eax (must preserve CF=1);
        // setb bl; cmp eax, 2; jge +2; mov ecx, 99; hlt->jmp end
        let code = [
            0xb0, 0x80, // mov al, 0x80
            0x04, 0x80, // add al, 0x80 -> al=0, CF=1, ZF=1, OF=1
            0x40, // inc eax -> eax=1, CF still 1
            0x0f, 0x92, 0xc3, // setb bl -> bl=1
            0x83, 0xf8, 0x02, // cmp eax, 2
            0x7d, 0x05, // jge end
            0xb9, 0x63, 0x00, 0x00, 0x00, // mov ecx, 99
            0xe9, 0x00, 0x10, 0x00, 0x00, // jmp 0x1017
        ];
        let (c, _) = run_both(&code, |_, _| {}, 8);
        assert_eq!(c.regs[0], 1);
        assert_eq!(c.regs[3] & 0xff, 1);
        assert_eq!(c.regs[1], 99);
        assert_eq!(c.eflags & CF, CF);
    }

    #[test]
    fn fallback_repne_scasb_keeps_own_eip() {
        // push ebp; mov ebp, esp; xor eax, eax; mov ecx, -1; repne scasb; jmp 0x7eff_0000
        let code = [
            0x55, // push ebp
            0x89, 0xe5, // mov ebp, esp
            0x31, 0xc0, // xor eax, eax
            0xb9, 0xff, 0xff, 0xff, 0xff, // mov ecx, -1
            0xf2, 0xae, // repne scasb
            0xeb, 0x00, // jmp +0 (next)
        ];
        let (c, _) = run_both(
            &code,
            |cpu, mem| {
                cpu.regs[EDI] = 2048;
                mem.write(2048, b"abc\0").unwrap();
            },
            9,
        );
        assert_eq!(c.regs[EDI], 2052);
        assert_eq!(c.regs[ECX], 0xffff_fffb);
        assert_eq!(c.regs[ESP], 4092);
    }

    #[test]
    fn bulk_rep_movs_stos_and_overlap_fallback() {
        // rep movsd then rep stosd
        let code = [
            0xf3, 0xa5, // rep movsd
            0xf3, 0xab, // rep stosd
        ];
        let mut m = Memory::new(8192).unwrap();
        m.protect(0, 8192, 7).unwrap();
        m.write(0, &code).unwrap();
        m.write(1024, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let mut c = Cpu::default();
        c.regs[ESI] = 1024;
        c.regs[EDI] = 1536;
        c.regs[ECX] = 2;
        let mut b = BlockInterpreter::default();
        assert_eq!(b.run_blocks(&mut c, &mut m, 2, 0x7eff_0000).unwrap(), 2);
        assert_eq!(m.bytes(1536, 8).unwrap(), &[1, 2, 3, 4, 5, 6, 7, 8]);
        // Forward-clobbering overlap falls back to sequential iteration.
        c.eip = 0;
        c.regs[ESI] = 1024;
        c.regs[EDI] = 1028;
        c.regs[ECX] = 2;
        let mut ran = 0;
        while c.regs[ECX] > 0 {
            ran += b.run_blocks(&mut c, &mut m, 2 - ran, 0x7eff_0000).unwrap();
        }
        assert_eq!(ran, 2);
        assert_eq!(m.bytes(1028, 8).unwrap(), &[1, 2, 3, 4, 1, 2, 3, 4]);
        // Bulk rep stosd
        c.eip = 2;
        c.regs[EAX] = 0xdead_beef;
        c.regs[EDI] = 2048;
        c.regs[ECX] = 4;
        assert_eq!(b.run_blocks(&mut c, &mut m, 4, 0x7eff_0000).unwrap(), 4);
        for off in [2048u32, 2052, 2056, 2060] {
            assert_eq!(m.read_u32(off).unwrap(), 0xdead_beef);
        }
    }

    #[test]
    fn self_modifying_block_invalidates_immediately() {
        // Patch next instruction from `mov eax, 1` to `mov eax, 2`.
        let code = [
            0xc6, 0x05, 0x08, 0x00, 0x00, 0x00, 0x02, // mov byte [8], 2
            0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1 (patched to 2)
        ];
        let (c, _) = run_both(&code, |_, _| {}, 2);
        assert_eq!(c.regs[EAX], 2);
    }

    #[test]
    fn linked_loop_matches_interpreter() {
        // Sum 1..=10 in eax
        let code = [
            0x31, 0xc0, // xor eax, eax
            0xb9, 0x0a, 0x00, 0x00, 0x00, // mov ecx, 10
            0x01, 0xc8, // add eax, ecx
            0x49, // dec ecx
            0x75, 0xfb, // jne -5 (to add eax, ecx)
        ];
        let (c, _) = run_both(&code, |_, _| {}, 32);
        assert_eq!(c.regs[EAX], 55);
        assert_eq!(c.regs[ECX], 0);
    }
}
