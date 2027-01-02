mod alu;
mod block;
mod fpu;
mod mmx;
mod sse;

#[cfg(target_arch = "wasm32")]
pub use block::jit::{JitStats, WasmJit};
pub use block::BlockInterpreter;

use crate::{memory::Memory, Result};
use alu::*;
use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

pub const EAX: usize = 0;
pub const ECX: usize = 1;
pub const EDX: usize = 2;
pub const EBX: usize = 3;
pub const ESP: usize = 4;
pub const EBP: usize = 5;
pub const ESI: usize = 6;
pub const EDI: usize = 7;

#[derive(Clone, Debug)]
pub struct Cpu {
    pub fpu: fpu::Fpu,
    pub xmm: [u128; 8],
    pub mxcsr: u32,
    pub regs: [u32; 8],
    pub eip: u32,
    pub eflags: u32,
    pub fs_base: u32,
    pub tsc: u64,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            fpu: Default::default(),
            xmm: [0; 8],
            mxcsr: 0x1f80,
            regs: [0; 8],
            eip: 0,
            eflags: 0x202,
            fs_base: 0,
            tsc: 0,
        }
    }
}

pub trait CpuBackend {
    /// One instruction or one REP iteration. The process intercepts thunks before this call.
    fn step(&mut self, cpu: &mut Cpu, mem: &mut Memory) -> Result<()>;

    /// Execute up to `budget` instructions while `cpu.eip < thunk_limit`.
    fn run_blocks(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        thunk_limit: u32,
    ) -> Result<u32> {
        let (ran, status) = step_loop(self, cpu, mem, budget, thunk_limit);
        status.map(|()| ran)
    }

    /// Include the completed prefix even when the next instruction faults.
    /// Block backends already return a nonempty prefix before reporting an
    /// error. Scalar backends can return both without replaying the fault.
    fn run_counted(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        thunk_limit: u32,
    ) -> (u32, Result<()>) {
        match self.run_blocks(cpu, mem, budget, thunk_limit) {
            Ok(n) => (n, Ok(())),
            Err(e) => (0, Err(e)),
        }
    }
}

fn step_loop(
    backend: &mut (impl CpuBackend + ?Sized),
    cpu: &mut Cpu,
    mem: &mut Memory,
    budget: u32,
    thunk_limit: u32,
) -> (u32, Result<()>) {
    let mut ran = 0;
    while ran < budget && cpu.eip < thunk_limit {
        if let Err(e) = backend.step(cpu, mem) {
            return (ran, Err(e));
        }
        ran += 1;
    }
    (ran, Ok(()))
}

pub struct Interpreter;

/// Direct-mapped decode cache. Byte validation also covers self-modifying code.
#[derive(Default, Clone)]
struct Slot {
    bytes: [u8; 15],
    ins: Instruction,
}
pub struct CachedInterpreter(Vec<Slot>);
impl Default for CachedInterpreter {
    fn default() -> Self {
        Self(vec![Slot::default(); 65536])
    }
}
impl CpuBackend for CachedInterpreter {
    fn run_counted(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        thunk_limit: u32,
    ) -> (u32, Result<()>) {
        step_loop(self, cpu, mem, budget, thunk_limit)
    }

    fn step(&mut self, cpu: &mut Cpu, mem: &mut Memory) -> Result<()> {
        let ip = cpu.eip;
        let slot = &mut self.0[ip as u16 as usize];
        let data = mem.fetch(ip).map_err(|e| format!("EIP={ip:#010x}: {e}"))?;
        let len = slot.ins.len();
        if len == 0 || slot.ins.ip32() != ip || data.len() < len || slot.bytes[..len] != data[..len]
        {
            slot.ins = Decoder::with_ip(32, data, ip as u64, DecoderOptions::NONE).decode();
            slot.bytes[..data.len()].copy_from_slice(data);
        }
        let result = if (0xd8..=0xdf).contains(&slot.bytes[0]) {
            cpu.eip = slot.ins.next_ip32();
            cpu.float(mem, &slot.ins)
        } else {
            cpu.execute(mem, &slot.ins)
        };
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                cpu.eip = ip;
                Err(format!(
                    "EIP={ip:#010x} {:02X?} {:?}: {err}",
                    &slot.bytes[..slot.ins.len().max(1)],
                    slot.ins.code()
                ))
            }
        }
    }
}

impl CpuBackend for Interpreter {
    fn run_counted(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        thunk_limit: u32,
    ) -> (u32, Result<()>) {
        step_loop(self, cpu, mem, budget, thunk_limit)
    }

    fn step(&mut self, cpu: &mut Cpu, mem: &mut Memory) -> Result<()> {
        let ip = cpu.eip;
        let bytes = mem.fetch(ip).map_err(|e| format!("EIP={ip:#010x}: {e}"))?;
        let mut decoder = Decoder::with_ip(32, bytes, ip as u64, DecoderOptions::NONE);
        let ins = decoder.decode();
        if bytes.len() < 15 && decoder.last_error() == iced_x86::DecoderError::NoMoreBytes {
            // A missing continuation byte faults on the next page. Do not
            // report #UD or probe that page for a complete instruction.
            mem.fetch(ip + bytes.len() as u32)
                .map_err(|e| format!("EIP={ip:#010x}: {e}"))?;
        }
        let mut next = cpu.clone();
        match next.execute(mem, &ins) {
            Ok(()) => {
                *cpu = next;
                Ok(())
            }
            Err(err) => {
                let bytes = mem.fetch(ip)?;
                let len = ins.len().max(1).min(bytes.len());
                Err(format!(
                    "EIP={ip:#010x} {:02X?} {:?}: {err}",
                    &bytes[..len],
                    ins.code()
                ))
            }
        }
    }
}

fn reg_parts(reg: Register) -> Result<(usize, usize, u32)> {
    let index = reg.full_register32().number();
    if !reg.is_gpr() || index >= 8 || reg.size() > 4 {
        return Err(format!("unsupported register {reg:?}"));
    }
    let shift = if matches!(
        reg,
        Register::AH | Register::BH | Register::CH | Register::DH
    ) {
        8
    } else {
        0
    };
    Ok((index, reg.size(), shift))
}

fn load(mem: &Memory, addr: u32, width: usize) -> Result<u32> {
    match width {
        1 => Ok(mem.read_u8(addr)? as u32),
        2 => Ok(mem.read_u16(addr)? as u32),
        4 => mem.read_u32(addr),
        _ => Err(format!("unsupported memory width {width}")),
    }
}
fn store(mem: &mut Memory, addr: u32, width: usize, value: u32) -> Result<()> {
    match width {
        1 => mem.write_u8(addr, value as u8),
        2 => mem.write_u16(addr, value as u16),
        4 => mem.write_u32(addr, value),
        _ => Err(format!("unsupported memory width {width}")),
    }
}

fn width(i: &Instruction, n: u32) -> Result<usize> {
    match i.op_kind(n) {
        OpKind::Register => Ok(reg_parts(i.op_register(n))?.1),
        OpKind::Memory if matches!(i.memory_size().size(), 1 | 2 | 4) => Ok(i.memory_size().size()),
        _ => Err("unsupported operand width".into()),
    }
}

impl Cpu {
    pub fn snapshot(&self) -> [u32; 11] {
        let mut values = [0; 11];
        values[..8].copy_from_slice(&self.regs);
        values[8..].copy_from_slice(&[self.eip, self.eflags, self.fs_base]);
        values
    }
    pub fn push(&mut self, mem: &mut Memory, value: u32) -> Result<()> {
        let sp = self.regs[ESP].wrapping_sub(4);
        mem.write_u32(sp, value)?;
        self.regs[ESP] = sp;
        Ok(())
    }
    fn pop(&mut self, mem: &Memory) -> Result<u32> {
        let v = mem.read_u32(self.regs[ESP])?;
        self.regs[ESP] = self.regs[ESP].wrapping_add(4);
        Ok(v)
    }
    fn read_reg(&self, r: Register) -> Result<u32> {
        let (idx, size, shift) = reg_parts(r)?;
        Ok((self.regs[idx] >> shift) & mask(size))
    }
    fn address(&self, i: &Instruction, n: u32) -> Result<u32> {
        let base = i.memory_base();
        let index = i.memory_index();
        if i.segment_prefix() == Register::None
            && (base == Register::None || base.is_gpr32())
            && (index == Register::None || index.is_gpr32())
        {
            let mut addr = i.memory_displacement32();
            if base != Register::None {
                addr = addr.wrapping_add(self.regs[base.number()]);
            }
            if index != Register::None {
                addr = addr
                    .wrapping_add(self.regs[index.number()].wrapping_mul(i.memory_index_scale()));
            }
            return Ok(addr);
        }
        i.virtual_address(n, 0, |reg, _, _| match reg {
            Register::FS => Some(if i.mnemonic() == Mnemonic::Lea {
                0
            } else {
                self.fs_base as u64
            }),
            Register::DS | Register::SS | Register::CS | Register::ES => Some(0),
            _ => self.read_reg(reg).ok().map(u64::from),
        })
        .map(|v| v as u32)
        .ok_or("unsupported address or segment".into())
    }
    fn read(&self, mem: &Memory, i: &Instruction, n: u32) -> Result<u32> {
        match i.op_kind(n) {
            OpKind::Register => self.read_reg(i.op_register(n)),
            OpKind::Memory => load(mem, self.address(i, n)?, width(i, n)?),
            OpKind::Immediate8
            | OpKind::Immediate16
            | OpKind::Immediate32
            | OpKind::Immediate8to32
            | OpKind::Immediate8to16 => Ok(i.immediate(n) as u32),
            OpKind::NearBranch32 => Ok(i.near_branch32()),
            k => Err(format!("unsupported operand {k:?}")),
        }
    }
    fn write(&mut self, mem: &mut Memory, i: &Instruction, n: u32, v: u32) -> Result<()> {
        match i.op_kind(n) {
            OpKind::Register => {
                let (idx, size, shift) = reg_parts(i.op_register(n))?;
                let m = mask(size) << shift;
                self.regs[idx] = (self.regs[idx] & !m) | ((v << shift) & m);
                Ok(())
            }
            OpKind::Memory => store(mem, self.address(i, n)?, width(i, n)?, v),
            _ => Err("invalid destination".into()),
        }
    }

    fn execute(&mut self, mem: &mut Memory, i: &Instruction) -> Result<()> {
        use Mnemonic::*;
        let op = i.mnemonic();
        if i.is_string_instruction() {
            return self.string_op(mem, i);
        }
        self.eip = i.next_ip32();
        if i.is_jcc_short_or_near() {
            if self.condition(i.condition_code()) {
                self.eip = self.read(mem, i, 0)?;
            }
            return Ok(());
        }
        match op {
            // Cache prefetches are hints and do not fault on unmapped pages.
            Nop | Pause | Prefetcht0 | Prefetcht1 | Prefetcht2 | Prefetchnta => {}
            // Guest threads run serially. Stores commit synchronously, including
            // non-temporal stores, so there is no pending write queue to drain.
            Sfence | Lfence | Mfence => {}
            Movntps | Movntpd | Movntdq | Cvtps2pi | Cvttps2pi | Cvtpd2pi | Cvttpd2pi => {
                self.sse(mem, i)?
            }
            Rol | Ror => {
                let w = width(i, 0)?;
                let bits = w as u32 * 8;
                let count = self.read(mem, i, 1)? & 31;
                let shift = count % bits;
                if count != 0 {
                    let v = self.read(mem, i, 0)?;
                    let result = if shift == 0 {
                        v
                    } else if op == Rol {
                        ((v << shift) | (v >> (bits - shift))) & mask(w)
                    } else {
                        ((v >> shift) | (v << (bits - shift))) & mask(w)
                    };
                    let cf = if op == Rol {
                        result & 1 != 0
                    } else {
                        (result >> (bits - 1)) & 1 != 0
                    };
                    self.set(CF, cf);
                    if count == 1 {
                        let of = if op == Rol {
                            (result ^ (result >> (bits - 1))) & 1 != 0
                        } else {
                            ((result >> (bits - 1)) ^ (result >> (bits - 2))) & 1 != 0
                        };
                        self.set(OF, of);
                    }
                    self.write(mem, i, 0, result)?;
                }
            }
            Xadd => {
                let w = width(i, 0)?;
                let dst = self.read(mem, i, 0)?;
                let src = self.read(mem, i, 1)?;
                let sum = self.alu(Add, w, dst, src);
                // Resolve memory destination before updating source register if aliased.
                self.write(mem, i, 0, sum)?;
                self.write(mem, i, 1, dst)?;
            }
            Cmpxchg => {
                let w = width(i, 0)?;
                let m = mask(w);
                let acc = self.regs[EAX] & m;
                let dst = self.read(mem, i, 0)?;
                let src = self.read(mem, i, 1)?;
                let _ = self.alu(Cmp, w, acc, dst);
                if acc == dst {
                    self.write(mem, i, 0, src)?;
                } else {
                    self.regs[EAX] = (self.regs[EAX] & !m) | (dst & m);
                }
            }
            Bt | Bts | Btr | Btc => {
                let w = width(i, 0)?;
                let bits = (w * 8) as u32;
                let raw_bit = self.read(mem, i, 1)?;
                if i.op0_kind() == OpKind::Memory {
                    let bit_i = if matches!(
                        i.op1_kind(),
                        OpKind::Immediate8 | OpKind::Immediate8to32 | OpKind::Immediate8to16
                    ) {
                        (raw_bit & (bits - 1)) as i32
                    } else {
                        signed(raw_bit, w)
                    };
                    let base_addr = self.address(i, 0)?;
                    let byte_addr = base_addr.wrapping_add(bit_i.div_euclid(8) as u32);
                    let mask_b = 1u8 << (bit_i.rem_euclid(8) as u32);
                    let cur = mem.read_u8(byte_addr)?;
                    self.set(CF, cur & mask_b != 0);
                    let next = match op {
                        Bts => cur | mask_b,
                        Btr => cur & !mask_b,
                        Btc => cur ^ mask_b,
                        _ => cur,
                    };
                    if op != Bt {
                        mem.write_u8(byte_addr, next)?;
                    }
                } else {
                    let idx = raw_bit & (bits - 1);
                    let cur = self.read(mem, i, 0)?;
                    self.set(CF, (cur >> idx) & 1 != 0);
                    let next = match op {
                        Bts => cur | (1 << idx),
                        Btr => cur & !(1 << idx),
                        Btc => cur ^ (1 << idx),
                        _ => cur,
                    };
                    if op != Bt {
                        self.write(mem, i, 0, next)?;
                    }
                }
            }
            Bsf | Bsr => {
                let w = width(i, 0)?;
                let v = self.read(mem, i, 1)? & mask(w);
                if v == 0 {
                    self.set(ZF, true);
                } else {
                    self.set(ZF, false);
                    let idx = if op == Bsf {
                        v.trailing_zeros()
                    } else {
                        31 - v.leading_zeros()
                    };
                    self.write(mem, i, 0, idx)?;
                }
            }
            Xlatb => {
                let p = self.regs[EBX].wrapping_add(self.regs[EAX] & 255);
                self.regs[EAX] = (self.regs[EAX] & !255) | mem.read_u8(p)? as u32;
            }
            Shld | Shrd if width(i, 0)? == 4 => {
                let a = self.read(mem, i, 0)?;
                let b = self.read(mem, i, 1)?;
                let count = self.read(mem, i, 2)? & 31;
                if count != 0 {
                    let v = if op == Shld {
                        (a << count) | (b >> (32 - count))
                    } else {
                        (a >> count) | (b << (32 - count))
                    };
                    self.set(
                        CF,
                        if op == Shld {
                            a >> (32 - count) & 1 != 0
                        } else {
                            a >> (count - 1) & 1 != 0
                        },
                    );
                    self.set(OF, (a ^ v) >> 31 != 0);
                    self.szp(v, 1 << 31);
                    self.write(mem, i, 0, v)?;
                }
            }
            Cpuid => {
                let [a, b, c, d] = match self.regs[EAX] {
                    0 => [1, 0x756e6547, 0x6c65746e, 0x49656e69],
                    1 => [
                        0x633,
                        0,
                        0,
                        1 | 1 << 4 | 1 << 15 | 1 << 23 | 1 << 24 | 1 << 25 | 1 << 26,
                    ],
                    _ => [0; 4],
                };
                self.regs[..4].copy_from_slice(&[a, c, d, b]);
            }
            Rdtsc => {
                self.tsc = self.tsc.wrapping_add(1000);
                self.regs[EAX] = self.tsc as u32;
                self.regs[EDX] = (self.tsc >> 32) as u32;
            }
            Mov | Movzx | Movsx | Lea => {
                if op == Mov && i.op0_register().is_segment_register() {
                    let _ = self.read(mem, i, 1)?;
                } else if op == Mov && i.op1_register().is_segment_register() {
                    let seg = match i.op1_register() {
                        Register::CS => 0x1b,
                        Register::DS | Register::ES | Register::SS => 0x23,
                        Register::FS => 0x3b,
                        _ => 0,
                    };
                    self.write(mem, i, 0, seg)?;
                } else {
                    let v = match op {
                        Lea => self.address(i, 1)?,
                        Movsx => signed(self.read(mem, i, 1)?, width(i, 1)?) as u32,
                        _ => self.read(mem, i, 1)?,
                    };
                    self.write(mem, i, 0, v)?;
                }
            }
            Bswap if width(i, 0)? == 4 => {
                let value = self.read(mem, i, 0)?;
                self.write(mem, i, 0, value.swap_bytes())?;
            }
            Xchg => {
                let a = self.read(mem, i, 0)?;
                let b = self.read(mem, i, 1)?;
                // Resolve a memory destination before modifying its possible index register.
                if i.op1_kind() == OpKind::Memory {
                    self.write(mem, i, 1, a)?;
                    self.write(mem, i, 0, b)?;
                } else {
                    self.write(mem, i, 0, b)?;
                    self.write(mem, i, 1, a)?;
                }
            }
            Add | Sub | Adc | Sbb | Cmp | And | Or | Xor | Test | Shl | Shr | Sar => {
                let a = self.read(mem, i, 0)?;
                let b = self.read(mem, i, 1)?;
                let v = self.alu(op, width(i, 0)?, a, b);
                if !matches!(op, Cmp | Test) {
                    self.write(mem, i, 0, v)?;
                }
            }
            Inc | Dec | Neg | Not => {
                let a = self.read(mem, i, 0)?;
                let w = width(i, 0)?;
                let v = match op {
                    Not => !a,
                    Neg => self.alu(op, w, 0, a),
                    _ => self.alu(op, w, a, 1),
                };
                self.write(mem, i, 0, v)?;
            }
            Mul if i.code() == iced_x86::Code::Mul_rm32 => {
                let product = u64::from(self.regs[EAX]) * u64::from(self.read(mem, i, 0)?);
                self.regs[EAX] = product as u32;
                self.regs[EDX] = (product >> 32) as u32;
                self.set(CF | OF, self.regs[EDX] != 0);
            }
            Imul if i.op_count() >= 2 => {
                let a = self.read(mem, i, i.op_count() - 2)?;
                let b = self.read(mem, i, i.op_count() - 1)?;
                let v = self.imul(a, b, width(i, 0)?);
                self.write(mem, i, 0, v)?;
            }
            Cdq => self.regs[EDX] = ((self.regs[EAX] as i32) >> 31) as u32,
            Idiv | Div if width(i, 0)? == 4 => {
                let dividend = (self.regs[EDX] as u64) << 32 | self.regs[EAX] as u64;
                let divisor = self.read(mem, i, 0)?;
                if divisor == 0 {
                    return Err("#DE divide by zero".into());
                }
                let (q, r) = if op == Idiv {
                    let a = dividend as i64;
                    let b = divisor as i32 as i64;
                    let q = a
                        .checked_div(b)
                        .and_then(|v| i32::try_from(v).ok())
                        .ok_or("#DE quotient overflow")?;
                    (q as u32, (a % b) as u32)
                } else {
                    (
                        u32::try_from(dividend / divisor as u64)
                            .map_err(|_| "#DE quotient overflow")?,
                        (dividend % divisor as u64) as u32,
                    )
                };
                self.regs[EAX] = q;
                self.regs[EDX] = r;
            }
            Imul | Mul if i.op_count() == 1 && width(i, 0)? < 4 => {
                let w = width(i, 0)?;
                let b = self.read(mem, i, 0)?;
                let a = self.regs[EAX] & mask(w);
                let v = if op == Imul {
                    (signed(a, w) * signed(b, w)) as u32
                } else {
                    a * b
                };
                self.set(
                    CF | OF,
                    if op == Imul {
                        signed(v, w) as u32 != v
                    } else {
                        v > mask(w)
                    },
                );
                self.regs[EAX] = (self.regs[EAX] & 0xffff0000) | (v & 65535);
                if w == 2 {
                    self.regs[EDX] = (self.regs[EDX] & 0xffff0000) | (v >> 16);
                }
            }
            Imul if width(i, 0)? == 4 => {
                let v = self.regs[EAX] as i32 as i64 * self.read(mem, i, 0)? as i32 as i64;
                self.regs[EAX] = v as u32;
                self.regs[EDX] = (v >> 32) as u32;
                self.set(CF | OF, v != v as i32 as i64);
            }
            Sahf => self.eflags = (self.eflags & !0xd5) | ((self.regs[EAX] >> 8) & 0xd5),
            Lahf => self.regs[EAX] = (self.regs[EAX] & !0xff00) | (((self.eflags & 0xd5) | 2) << 8),
            Cbw => {
                let ax = signed(self.regs[EAX], 1) as u16;
                self.regs[EAX] = (self.regs[EAX] & 0xffff_0000) | u32::from(ax);
            }
            Cwde => self.regs[EAX] = signed(self.regs[EAX], 2) as u32,
            Push if i.stack_pointer_increment() == -4 => {
                let v =
                    if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() {
                        match i.op0_register() {
                            Register::CS => 0x1b,
                            Register::DS | Register::ES | Register::SS => 0x23,
                            Register::FS => 0x3b,
                            _ => 0,
                        }
                    } else {
                        self.read(mem, i, 0)?
                    };
                self.push(mem, v)?;
            }
            Pop if i.stack_pointer_increment() == 4 => {
                let v = self.pop(mem)?;
                if !(i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register()) {
                    self.write(mem, i, 0, v)?;
                }
            }
            Pushfd => self.push(mem, self.eflags)?,
            Popfd => self.eflags = self.pop(mem)? | 2,
            Pushad => {
                let sp = self.regs[ESP];
                for reg in [EAX, ECX, EDX, EBX] {
                    self.push(mem, self.regs[reg])?;
                }
                self.push(mem, sp)?;
                for reg in [EBP, ESI, EDI] {
                    self.push(mem, self.regs[reg])?;
                }
            }
            Popad => {
                for reg in [EDI, ESI, EBP] {
                    self.regs[reg] = self.pop(mem)?;
                }
                let _ = self.pop(mem)?;
                for reg in [EBX, EDX, ECX, EAX] {
                    self.regs[reg] = self.pop(mem)?;
                }
            }
            Leave if i.code() == iced_x86::Code::Leaved => {
                self.regs[ESP] = self.regs[EBP];
                self.regs[EBP] = self.pop(mem)?;
            }
            Call if i.stack_pointer_increment() == -4
                && !i.is_call_far()
                && !i.is_call_far_indirect() =>
            {
                let dest = self.read(mem, i, 0)?;
                self.push(mem, self.eip)?;
                self.eip = dest;
            }
            Jmp if !i.is_jmp_far() && !i.is_jmp_far_indirect() => {
                self.eip = self.read(mem, i, 0)?
            }
            Ret if matches!(
                i.code(),
                iced_x86::Code::Retnd | iced_x86::Code::Retnd_imm16
            ) =>
            {
                self.eip = self.pop(mem)?;
                if i.op_count() == 1 {
                    self.regs[ESP] = self.regs[ESP].wrapping_add(i.immediate16() as u32);
                }
            }
            Loop | Loope | Loopne | Jecxz if i.op0_kind() == OpKind::NearBranch32 => {
                if op != Jecxz {
                    self.regs[ECX] = self.regs[ECX].wrapping_sub(1);
                }
                let take = match op {
                    Jecxz => self.regs[ECX] == 0,
                    Loop => self.regs[ECX] != 0,
                    _ => self.regs[ECX] != 0 && self.condition(i.condition_code()),
                };
                if take {
                    self.eip = i.near_branch32();
                }
            }
            Seto | Setno | Setb | Setae | Sete | Setne | Setbe | Seta | Sets | Setns | Setp
            | Setnp | Setl | Setge | Setle | Setg => {
                self.write(mem, i, 0, self.condition(i.condition_code()) as u32)?
            }
            Cmovo | Cmovno | Cmovb | Cmovae | Cmove | Cmovne | Cmovbe | Cmova | Cmovs | Cmovns
            | Cmovp | Cmovnp | Cmovl | Cmovge | Cmovle | Cmovg => {
                let v = self.read(mem, i, 1)?;
                if self.condition(i.condition_code()) {
                    self.write(mem, i, 0, v)?;
                }
            }
            Clc => self.set(CF, false),
            Stc => self.set(CF, true),
            Cld => self.set(DF, false),
            Std => self.set(DF, true),
            Wait => self.float(mem, i)?,
            Movss | Movsd | Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Movlps
            | Movhps | Movlpd | Movhpd | Movhlps | Movlhps | Movmskps | Movmskpd | Addss
            | Subss | Mulss | Divss | Sqrtss | Rsqrtss | Rcpss | Rsqrtps | Rcpps | Minss
            | Maxss | Addsd | Subsd | Mulsd | Divsd | Sqrtsd | Minsd | Maxsd | Addps | Subps
            | Mulps | Divps | Sqrtps | Minps | Maxps | Addpd | Subpd | Mulpd | Divpd | Sqrtpd
            | Minpd | Maxpd | Xorps | Xorpd | Andps | Andpd | Andnps | Andnpd | Orps | Orpd
            | Comiss | Ucomiss | Comisd | Ucomisd | Cmpss | Cmpsd | Cmpps | Cmppd | Cvtsi2ss
            | Cvtsi2sd | Cvtss2si | Cvttss2si | Cvtsd2si | Cvttsd2si | Cvtss2sd | Cvtsd2ss
            | Cvtps2pd | Cvtpd2ps | Cvtdq2pd | Cvtdq2ps | Cvtpd2dq | Cvttpd2dq | Cvtps2dq
            | Cvttps2dq | Shufps | Shufpd | Unpcklps | Unpckhps | Unpcklpd | Unpckhpd | Pshufd
            | Pshuflw | Pshufhw | Pmovmskb | Stmxcsr | Ldmxcsr | Pslldq | Psrldq | Punpcklqdq
            | Punpckhqdq => self.sse(mem, i)?,
            Movq | Movd | Emms | Pextrw | Pinsrw | Pand | Pandn | Por | Pxor | Paddb | Psubb
            | Paddsb | Psubsb | Paddusb | Psubusb | Paddw | Psubw | Paddsw | Psubsw | Paddusw
            | Psubusw | Paddd | Psubd | Paddq | Psubq | Pmullw | Pmulhw | Pmulhuw | Pmaddwd
            | Pavgb | Pavgw | Pcmpeqb | Pcmpeqw | Pcmpeqd | Pcmpgtb | Pcmpgtw | Pcmpgtd | Psllq
            | Psrlq | Psraw | Psrad | Psllw | Pslld | Psrlw | Psrld | Packsswb | Packssdw
            | Packuswb | Punpcklbw | Punpckhbw | Punpckhwd | Punpcklwd | Punpckhdq | Punpckldq => {
                if Self::has_xmm(i) {
                    self.sse(mem, i)?
                } else {
                    self.mmx(mem, i)?
                }
            }
            _ if matches!(i.code().encoding(), iced_x86::EncodingKind::Legacy)
                && (0xd8..=0xdf).contains(&mem.fetch(i.ip32())?[0]) =>
            {
                self.float(mem, i)?
            }
            _ => return Err("unimplemented x86 instruction".into()),
        }
        Ok(())
    }

    fn string_op(&mut self, mem: &mut Memory, i: &Instruction) -> Result<()> {
        use Mnemonic::*;
        let op = i.mnemonic();
        let w = match op {
            Movsb | Stosb | Lodsb | Cmpsb | Scasb => 1,
            Movsw | Stosw | Lodsw | Cmpsw | Scasw => 2,
            Movsd | Stosd | Lodsd | Cmpsd | Scasd => 4,
            _ => return Err("unimplemented string instruction".into()),
        };
        if i.op_kinds()
            .any(|k| matches!(k, OpKind::MemorySegSI | OpKind::MemoryESDI))
        {
            return Err("16-bit string addressing unsupported".into());
        }
        let rep = i.has_rep_prefix() || i.has_repne_prefix();
        if rep && self.regs[ECX] == 0 {
            self.eip = i.next_ip32();
            return Ok(());
        }
        let delta = if self.flag(DF) {
            0u32.wrapping_sub(w as u32)
        } else {
            w as u32
        };
        let src = self.regs[ESI].wrapping_add(match i.segment_prefix() {
            Register::FS => self.fs_base,
            Register::GS => return Err("unsupported GS segment".into()),
            _ => 0,
        });
        let dst = self.regs[EDI];
        let acc = self.regs[EAX] & mask(w);
        match op {
            Movsb | Movsw | Movsd => store(mem, dst, w, load(mem, src, w)?)?,
            Stosb | Stosw | Stosd => store(mem, dst, w, acc)?,
            Lodsb | Lodsw | Lodsd => {
                self.regs[EAX] = (self.regs[EAX] & !mask(w)) | load(mem, src, w)?
            }
            Cmpsb | Cmpsw | Cmpsd => {
                self.alu(Cmp, w, load(mem, src, w)?, load(mem, dst, w)?);
            }
            _ => {
                self.alu(Cmp, w, acc, load(mem, dst, w)?);
            }
        }
        if matches!(
            op,
            Movsb | Movsw | Movsd | Lodsb | Lodsw | Lodsd | Cmpsb | Cmpsw | Cmpsd
        ) {
            self.regs[ESI] = self.regs[ESI].wrapping_add(delta);
        }
        if !matches!(op, Lodsb | Lodsw | Lodsd) {
            self.regs[EDI] = dst.wrapping_add(delta);
        }
        if rep {
            self.regs[ECX] -= 1;
            let compare = matches!(op, Cmpsb | Cmpsw | Cmpsd | Scasb | Scasw | Scasd);
            if self.regs[ECX] != 0
                && (!compare || self.condition(iced_x86::ConditionCode::e) == i.has_rep_prefix())
            {
                return Ok(());
            }
        }
        self.eip = i.next_ip32();
        Ok(())
    }
}
