//! Scalar and packed SSE / SSE2 operations on 128-bit XMM registers.
use super::*;
use Mnemonic::*;

fn is_xmm(r: Register) -> bool {
    (Register::XMM0..=Register::XMM7).contains(&r)
}

// RCP and RSQRT ignore MXCSR rounding, treat subnormals as signed zero
// and may return an approximation. Use f32 precision for normal operands.
fn reciprocal(x: f32, sqrt: bool) -> f32 {
    if x.is_nan() {
        return f32::from_bits(x.to_bits() | 0x0040_0000);
    }
    if x == 0.0 || x.is_subnormal() {
        return f32::INFINITY.copysign(x);
    }
    if sqrt && x < 0.0 {
        return f32::from_bits(0xffc0_0000);
    }
    let y = if sqrt { x.sqrt() } else { x }.recip();
    if y.is_subnormal() {
        0.0_f32.copysign(y)
    } else {
        y
    }
}

fn f32_lanes(x: u128) -> [f32; 4] {
    std::array::from_fn(|k| f32::from_bits((x >> (k * 32)) as u32))
}
fn pack_f32(v: [f32; 4]) -> u128 {
    v.into_iter().enumerate().fold(0u128, |acc, (k, f)| {
        acc | ((f.to_bits() as u128) << (k * 32))
    })
}
fn f64_lanes(x: u128) -> [f64; 2] {
    [f64::from_bits(x as u64), f64::from_bits((x >> 64) as u64)]
}
fn pack_f64(v: [f64; 2]) -> u128 {
    (v[0].to_bits() as u128) | ((v[1].to_bits() as u128) << 64)
}
fn u32_lanes(x: u128) -> [u32; 4] {
    std::array::from_fn(|k| (x >> (k * 32)) as u32)
}
fn pack_u32(v: [u32; 4]) -> u128 {
    v.into_iter()
        .enumerate()
        .fold(0u128, |acc, (k, d)| acc | ((d as u128) << (k * 32)))
}

// SSE returns integer indefinite on masked invalid conversions. Rust's
// saturating float-to-int cast has different overflow and NaN behavior.
fn to_dword(value: f64, mxcsr: u32, truncate: bool) -> u32 {
    let mode = if truncate { 3 } else { (mxcsr >> 13) & 3 };
    let rounded = match mode {
        0 => value.round_ties_even(),
        1 => value.floor(),
        2 => value.ceil(),
        _ => value.trunc(),
    };
    if (i32::MIN as f64..=i32::MAX as f64).contains(&rounded) {
        rounded as i32 as u32
    } else {
        i32::MIN as u32
    }
}

fn cmp_f32(a: f32, b: f32, imm: u8) -> u32 {
    let ord = a.partial_cmp(&b);
    let hit = match imm & 7 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        3 => ord.is_none(),
        4 => a != b,
        5 => ord != Some(std::cmp::Ordering::Less),
        6 => matches!(ord, None | Some(std::cmp::Ordering::Greater)),
        _ => ord.is_some(),
    };
    if hit {
        u32::MAX
    } else {
        0
    }
}

fn cmp_f64(a: f64, b: f64, imm: u8) -> u64 {
    let ord = a.partial_cmp(&b);
    let hit = match imm & 7 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        3 => ord.is_none(),
        4 => a != b,
        5 => ord != Some(std::cmp::Ordering::Less),
        6 => matches!(ord, None | Some(std::cmp::Ordering::Greater)),
        _ => ord.is_some(),
    };
    if hit {
        u64::MAX
    } else {
        0
    }
}

impl Cpu {
    pub(super) fn has_xmm(i: &Instruction) -> bool {
        (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Register && is_xmm(i.op_register(n)))
    }

    fn read_xmm_src(&self, mem: &Memory, i: &Instruction, n: u32) -> Result<u128> {
        match i.op_kind(n) {
            OpKind::Immediate8 => Ok(i.immediate8() as u128),
            OpKind::Register if is_xmm(i.op_register(n)) => Ok(self.xmm[i.op_register(n).number()]),
            OpKind::Register => Ok(self.read_reg(i.op_register(n))? as u128),
            OpKind::Memory => {
                let addr = self.address(i, n)?;
                match i.memory_size().size() {
                    2 => Ok(mem.read_u16(addr)? as u128),
                    4 => Ok(mem.read_u32(addr)? as u128),
                    8 => {
                        let b: [u8; 8] = mem.bytes(addr, 8)?.try_into().unwrap();
                        Ok(u64::from_le_bytes(b) as u128)
                    }
                    16 => {
                        let b: [u8; 16] = mem.bytes(addr, 16)?.try_into().unwrap();
                        Ok(u128::from_le_bytes(b))
                    }
                    sz => Err(format!("unsupported SSE memory size {sz}")),
                }
            }
            k => Err(format!("unsupported SSE operand {k:?}")),
        }
    }

    fn write_xmm_mem(&self, mem: &mut Memory, i: &Instruction, n: u32, val: u128) -> Result<()> {
        let addr = self.address(i, n)?;
        if matches!(i.mnemonic(), Movntps | Movntpd | Movntdq) && addr & 15 != 0 {
            // A misaligned streaming store faults before modifying memory.
            return Err(format!(
                "access violation at {addr:#010x}, unaligned streaming store, required {:#x}",
                crate::memory::WRITE
            ));
        }
        match i.memory_size().size() {
            4 => mem.write_u32(addr, val as u32),
            8 => mem.write(addr, &(val as u64).to_le_bytes()),
            16 => mem.write(addr, &val.to_le_bytes()),
            sz => Err(format!("unsupported SSE memory size {sz}")),
        }
    }

    fn set_comi_flags(&mut self, ord: Option<std::cmp::Ordering>) {
        self.eflags &= !0x8d5; // clear OF, SF, ZF, AF, PF, CF
        match ord {
            None => self.eflags |= 0x45,                        // ZF=1, PF=1, CF=1
            Some(std::cmp::Ordering::Greater) => {}             // all 0
            Some(std::cmp::Ordering::Less) => self.eflags |= 1, // CF=1
            Some(std::cmp::Ordering::Equal) => self.eflags |= 0x40, // ZF=1
        }
    }

    pub(super) fn sse(&mut self, mem: &mut Memory, i: &Instruction) -> Result<()> {
        let op = i.mnemonic();
        match op {
            Cvtps2pi | Cvttps2pi | Cvtpd2pi | Cvttpd2pi => {
                // These SSE conversions write two packed dwords to MMX, not XMM.
                // Read both lanes before entering MMX state in case the load faults.
                let src = self.read_xmm_src(mem, i, 1)?;
                let lanes = if matches!(op, Cvtps2pi | Cvttps2pi) {
                    let [lo, hi, ..] = f32_lanes(src);
                    [lo as f64, hi as f64]
                } else {
                    f64_lanes(src)
                };
                let truncate = matches!(op, Cvttps2pi | Cvttpd2pi);
                let [lo, hi] = lanes.map(|x| u64::from(to_dword(x, self.mxcsr, truncate)));
                self.fpu.slots[i.op0_register().number()] = f64::from_bits(lo | hi << 32);
                self.fpu.valid = 0xff;
                self.fpu.status &= !0x3800;
                return Ok(());
            }
            Stmxcsr => {
                mem.write_u32(self.address(i, 0)?, self.mxcsr)?;
                return Ok(());
            }
            Ldmxcsr => {
                self.mxcsr = mem.read_u32(self.address(i, 0)?)?;
                return Ok(());
            }
            _ => {}
        }

        if i.op0_kind() == OpKind::Memory {
            let v = self.read_xmm_src(mem, i, 1)?;
            if op == Pextrw {
                return mem.write_u16(
                    self.address(i, 0)?,
                    (v >> (16 * (i.immediate8() & 7))) as u16,
                );
            }
            let out = match op {
                Movhps | Movhpd => (v >> 64) as u64 as u128,
                _ => v,
            };
            return self.write_xmm_mem(mem, i, 0, out);
        }

        let dst_reg = i.op0_register();
        if !is_xmm(dst_reg) {
            let src = self.read_xmm_src(mem, i, 1)?;
            let out = match op {
                Movd => src as u32,
                Pextrw => (src >> (16 * (i.immediate8() & 7))) as u16 as u32,
                Movmskps => {
                    let s = f32_lanes(src);
                    (0..4).fold(0u32, |m, k| m | (((s[k].to_bits() >> 31) & 1) << k))
                }
                Movmskpd => {
                    let s = f64_lanes(src);
                    (0..2).fold(0u32, |m, k| {
                        m | ((((s[k].to_bits() >> 63) & 1) as u32) << k)
                    })
                }
                Pmovmskb => {
                    let bytes = src.to_le_bytes();
                    (0..16).fold(0u32, |m, k| m | (((bytes[k] >> 7) as u32) << k))
                }
                Cvtss2si | Cvttss2si => to_dword(
                    f32::from_bits(src as u32) as f64,
                    self.mxcsr,
                    op == Cvttss2si,
                ),
                Cvtsd2si | Cvttsd2si => {
                    to_dword(f64::from_bits(src as u64), self.mxcsr, op == Cvttsd2si)
                }
                _ => return Err(format!("unsupported SSE GPR op {op:?}")),
            };
            return self.write(mem, i, 0, out);
        }

        let di = dst_reg.number();
        let a = self.xmm[di];
        let b = if i.op_count() >= 2 {
            self.read_xmm_src(mem, i, 1)?
        } else {
            0
        };
        let imm = if i.op_count() >= 3 { i.immediate8() } else { 0 };

        let af = f32_lanes(a);
        let bf = f32_lanes(b);
        let ad = f64_lanes(a);
        let bd = f64_lanes(b);
        let au = u32_lanes(a);
        let bu = u32_lanes(b);

        self.xmm[di] = match op {
            Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu => b,
            Movd => b as u32 as u128,
            Movq => b as u64 as u128,
            Movss => {
                if i.op1_kind() == OpKind::Memory {
                    b as u32 as u128
                } else {
                    (a & !0xffff_ffffu128) | (b as u32 as u128)
                }
            }
            Movsd => {
                if i.op1_kind() == OpKind::Memory {
                    b as u64 as u128
                } else {
                    (a & !0xffff_ffff_ffff_ffffu128) | (b as u64 as u128)
                }
            }
            Movlps | Movlpd => (a & !0xffff_ffff_ffff_ffffu128) | (b as u64 as u128),
            Movhps | Movhpd => (a & 0xffff_ffff_ffff_ffffu128) | ((b as u64 as u128) << 64),
            Movhlps => (a & !0xffff_ffff_ffff_ffffu128) | (b >> 64),
            Movlhps => (a & 0xffff_ffff_ffff_ffffu128) | ((b as u64 as u128) << 64),

            // Scalar single
            Addss => pack_f32([af[0] + bf[0], af[1], af[2], af[3]]),
            Subss => pack_f32([af[0] - bf[0], af[1], af[2], af[3]]),
            Mulss => pack_f32([af[0] * bf[0], af[1], af[2], af[3]]),
            Divss => pack_f32([af[0] / bf[0], af[1], af[2], af[3]]),
            Rcpss | Rsqrtss => {
                (a & !0xffff_ffffu128) | reciprocal(bf[0], op == Rsqrtss).to_bits() as u128
            }
            Rcpps | Rsqrtps => pack_f32(bf.map(|x| reciprocal(x, op == Rsqrtps))),
            Sqrtss => pack_f32([bf[0].sqrt(), af[1], af[2], af[3]]),
            Minss => pack_f32([
                if af[0] < bf[0] { af[0] } else { bf[0] },
                af[1],
                af[2],
                af[3],
            ]),
            Maxss => pack_f32([
                if af[0] > bf[0] { af[0] } else { bf[0] },
                af[1],
                af[2],
                af[3],
            ]),

            // Scalar double
            Addsd => pack_f64([ad[0] + bd[0], ad[1]]),
            Subsd => pack_f64([ad[0] - bd[0], ad[1]]),
            Mulsd => pack_f64([ad[0] * bd[0], ad[1]]),
            Divsd => pack_f64([ad[0] / bd[0], ad[1]]),
            Sqrtsd => pack_f64([bd[0].sqrt(), ad[1]]),
            Minsd => pack_f64([if ad[0] < bd[0] { ad[0] } else { bd[0] }, ad[1]]),
            Maxsd => pack_f64([if ad[0] > bd[0] { ad[0] } else { bd[0] }, ad[1]]),

            // Packed single
            Addps => pack_f32(std::array::from_fn(|k| af[k] + bf[k])),
            Subps => pack_f32(std::array::from_fn(|k| af[k] - bf[k])),
            Mulps => pack_f32(std::array::from_fn(|k| af[k] * bf[k])),
            Divps => pack_f32(std::array::from_fn(|k| af[k] / bf[k])),
            Sqrtps => pack_f32(std::array::from_fn(|k| bf[k].sqrt())),
            Minps => pack_f32(std::array::from_fn(|k| {
                if af[k] < bf[k] {
                    af[k]
                } else {
                    bf[k]
                }
            })),
            Maxps => pack_f32(std::array::from_fn(|k| {
                if af[k] > bf[k] {
                    af[k]
                } else {
                    bf[k]
                }
            })),

            // Packed double
            Addpd => pack_f64([ad[0] + bd[0], ad[1] + bd[1]]),
            Subpd => pack_f64([ad[0] - bd[0], ad[1] - bd[1]]),
            Mulpd => pack_f64([ad[0] * bd[0], ad[1] * bd[1]]),
            Divpd => pack_f64([ad[0] / bd[0], ad[1] / bd[1]]),
            Sqrtpd => pack_f64([bd[0].sqrt(), bd[1].sqrt()]),
            Minpd => pack_f64([
                if ad[0] < bd[0] { ad[0] } else { bd[0] },
                if ad[1] < bd[1] { ad[1] } else { bd[1] },
            ]),
            Maxpd => pack_f64([
                if ad[0] > bd[0] { ad[0] } else { bd[0] },
                if ad[1] > bd[1] { ad[1] } else { bd[1] },
            ]),

            // Bitwise
            Xorps | Xorpd | Pxor => a ^ b,
            Andps | Andpd | Pand => a & b,
            Andnps | Andnpd | Pandn => (!a) & b,
            Orps | Orpd | Por => a | b,

            // Compare (EFLAGS)
            Comiss | Ucomiss => {
                self.set_comi_flags(af[0].partial_cmp(&bf[0]));
                return Ok(());
            }
            Comisd | Ucomisd => {
                self.set_comi_flags(ad[0].partial_cmp(&bd[0]));
                return Ok(());
            }
            Cmpss => (a & !0xffff_ffffu128) | cmp_f32(af[0], bf[0], imm) as u128,
            Cmpsd => (a & !0xffff_ffff_ffff_ffffu128) | cmp_f64(ad[0], bd[0], imm) as u128,
            Cmpps => pack_u32(std::array::from_fn(|k| cmp_f32(af[k], bf[k], imm))),
            Cmppd => {
                (cmp_f64(ad[0], bd[0], imm) as u128) | ((cmp_f64(ad[1], bd[1], imm) as u128) << 64)
            }

            // Conversions
            Cvtsi2ss => {
                let s = self.read(mem, i, 1)? as i32 as f32;
                pack_f32([s, af[1], af[2], af[3]])
            }
            Cvtsi2sd => {
                let s = self.read(mem, i, 1)? as i32 as f64;
                pack_f64([s, ad[1]])
            }
            Cvtss2sd => pack_f64([bf[0] as f64, ad[1]]),
            Cvtsd2ss => pack_f32([bd[0] as f32, af[1], af[2], af[3]]),
            Cvtdq2pd => pack_f64([bu[0] as i32 as f64, bu[1] as i32 as f64]),
            Cvtdq2ps => pack_f32(bu.map(|v| v as i32 as f32)),
            Cvtpd2dq | Cvttpd2dq => {
                let [lo, hi] = bd.map(|v| to_dword(v, self.mxcsr, op == Cvttpd2dq));
                pack_u32([lo, hi, 0, 0])
            }
            Cvtps2dq | Cvttps2dq => {
                pack_u32(bf.map(|v| to_dword(v as f64, self.mxcsr, op == Cvttps2dq)))
            }
            Cvtps2pd => pack_f64([bf[0] as f64, bf[1] as f64]),
            Cvtpd2ps => pack_f32([bd[0] as f32, bd[1] as f32, 0.0, 0.0]),

            // Shuffle / unpack
            Shufps => pack_u32([
                au[(imm & 3) as usize],
                au[((imm >> 2) & 3) as usize],
                bu[((imm >> 4) & 3) as usize],
                bu[((imm >> 6) & 3) as usize],
            ]),
            Shufpd => pack_f64([ad[(imm & 1) as usize], bd[((imm >> 1) & 1) as usize]]),
            Unpcklps => pack_u32([au[0], bu[0], au[1], bu[1]]),
            Unpckhps => pack_u32([au[2], bu[2], au[3], bu[3]]),
            Unpcklpd => pack_f64([ad[0], bd[0]]),
            Unpckhpd => pack_f64([ad[1], bd[1]]),
            Pshufd => pack_u32([
                bu[(imm & 3) as usize],
                bu[((imm >> 2) & 3) as usize],
                bu[((imm >> 4) & 3) as usize],
                bu[((imm >> 6) & 3) as usize],
            ]),
            Pshuflw => {
                let hw: [u16; 8] = std::array::from_fn(|k| (b >> (k * 16)) as u16);
                let out = [
                    hw[(imm & 3) as usize],
                    hw[((imm >> 2) & 3) as usize],
                    hw[((imm >> 4) & 3) as usize],
                    hw[((imm >> 6) & 3) as usize],
                    hw[4],
                    hw[5],
                    hw[6],
                    hw[7],
                ];
                out.into_iter()
                    .enumerate()
                    .fold(0u128, |acc, (k, w)| acc | ((w as u128) << (k * 16)))
            }
            Pshufhw => {
                let hw: [u16; 8] = std::array::from_fn(|k| (b >> (k * 16)) as u16);
                let out = [
                    hw[0],
                    hw[1],
                    hw[2],
                    hw[3],
                    hw[4 + (imm & 3) as usize],
                    hw[4 + ((imm >> 2) & 3) as usize],
                    hw[4 + ((imm >> 4) & 3) as usize],
                    hw[4 + ((imm >> 6) & 3) as usize],
                ];
                out.into_iter()
                    .enumerate()
                    .fold(0u128, |acc, (k, w)| acc | ((w as u128) << (k * 16)))
            }
            Pinsrw => {
                let shift = 16 * (imm & 7);
                (a & !(0xffffu128 << shift)) | ((b as u16 as u128) << shift)
            }
            Pslldq => a.checked_shl(8 * b as u32).unwrap_or(0),
            Psrldq => a.checked_shr(8 * b as u32).unwrap_or(0),
            Punpcklqdq => (a as u64 as u128) | (b << 64),
            Punpckhqdq => (a >> 64) | (b & (u128::MAX << 64)),
            Psllq | Psrlq | Psraw | Psrad | Psllw | Pslld | Psrlw | Psrld => {
                // The low 64 bits supply one count for every lane, even
                // for a register/memory operand with a nonzero upper half.
                let lo = mmx::packed(op, a as u64, b as u64)?;
                let hi = mmx::packed(op, (a >> 64) as u64, b as u64)?;
                (lo as u128) | ((hi as u128) << 64)
            }
            Paddb | Psubb | Paddsb | Psubsb | Paddusb | Psubusb | Paddw | Psubw | Paddsw
            | Psubsw | Paddusw | Psubusw | Paddd | Psubd | Paddq | Psubq | Pmullw | Pmulhw
            | Pmulhuw | Pmaddwd | Pavgb | Pavgw | Pcmpeqb | Pcmpeqw | Pcmpeqd | Pcmpgtb
            | Pcmpgtw | Pcmpgtd => {
                let lo = mmx::packed(op, a as u64, b as u64)?;
                let hi = mmx::packed(op, (a >> 64) as u64, (b >> 64) as u64)?;
                (lo as u128) | ((hi as u128) << 64)
            }
            Packsswb | Packssdw | Packuswb => {
                let pack = |x: u128| mmx::packed(op, x as u64, (x >> 64) as u64);
                (pack(a)? as u128) | ((pack(b)? as u128) << 64)
            }
            Punpcklbw | Punpckhbw | Punpcklwd | Punpckhwd | Punpckldq | Punpckhdq => {
                let (low, high) = match op {
                    Punpcklbw | Punpckhbw => (Punpcklbw, Punpckhbw),
                    Punpcklwd | Punpckhwd => (Punpcklwd, Punpckhwd),
                    _ => (Punpckldq, Punpckhdq),
                };
                let shift = if op == high { 64 } else { 0 };
                let (x, y) = ((a >> shift) as u64, (b >> shift) as u64);
                mmx::packed(low, x, y)? as u128 | ((mmx::packed(high, x, y)? as u128) << 64)
            }
            _ => return Err(format!("unsupported SSE instruction {op:?}")),
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{EXEC, PAGE, RW};

    #[test]
    fn reciprocal_lanes_keep_scalar_upper_bits_and_fault_before_writing() {
        let mut mem = Memory::new(3 * PAGE as usize).unwrap();
        mem.protect(0, PAGE, RW | EXEC).unwrap();
        mem.write(
            0,
            &[
                0xf3, 0x0f, 0x52, 0xc3, 0x0f, 0x52, 0xc3, 0x0f, 0x53, 0xc3, 0xf3, 0x0f, 0x53, 0x02,
            ],
        )
        .unwrap();
        let mut cpu = Cpu::default();
        cpu.xmm[0] = u128::MAX;
        cpu.xmm[3] = pack_f32([4., -0., -1., f32::from_bits(1)]);
        let mut backend = BlockInterpreter::default();
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(cpu.xmm[0] >> 32, u128::MAX >> 32);
        assert_eq!(f32_lanes(cpu.xmm[0])[0], 0.5);
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(
            u32_lanes(cpu.xmm[0]),
            [0x3f000000, 0xff800000, 0xffc00000, 0x7f800000]
        );
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(
            f32_lanes(cpu.xmm[0]),
            [0.25, f32::NEG_INFINITY, -1., f32::INFINITY]
        );
        cpu.regs[EDX] = PAGE;
        let before = cpu.xmm;
        assert!(backend.step(&mut cpu, &mut mem).is_err());
        assert_eq!(cpu.eip, 10);
        assert_eq!(cpu.xmm, before);
    }

    #[test]
    fn sse2_packed_shifts_lane_access_and_fault_retry() {
        let mut mem = Memory::new(3 * PAGE as usize).unwrap();
        mem.protect(0, PAGE, RW | EXEC).unwrap();
        mem.protect(PAGE, PAGE, RW).unwrap();
        let mut cpu = Cpu::default();
        cpu.xmm[0] = (0x12345u128 << 108) | (0xabcdeu128 << 44);
        cpu.xmm[1] = (4 << 64) | 1;
        cpu.regs[EAX] = u32::MAX;
        mem.write(
            0,
            &[
                0x66, 0x0f, 0x73, 0xd0, 0x2c, // psrlq xmm0,44
                0x66, 0x0f, 0xc5, 0xc0, 0x00, // pextrw eax,xmm0,0
                0x66, 0x0f, 0xf3, 0xc1, // psllq xmm0,xmm1
                0x66, 0x0f, 0xc4, 0xc0, 0x0f, // pinsrw xmm0,eax,15
                0x66, 0x0f, 0xd3, 0x02, // psrlq xmm0,[edx]
                0x66, 0x0f, 0x73, 0xf8, 0x10, // pslldq xmm0,16
            ],
        )
        .unwrap();
        let mut backend = BlockInterpreter::default();
        let step = |backend: &mut BlockInterpreter, cpu: &mut Cpu, mem: &mut Memory| {
            assert_eq!(backend.run_blocks(cpu, mem, 1, u32::MAX).unwrap(), 1);
        };
        step(&mut backend, &mut cpu, &mut mem);
        assert_eq!(cpu.xmm[0], (0x12345 << 64) | 0xabcde);
        step(&mut backend, &mut cpu, &mut mem);
        assert_eq!(cpu.regs[EAX], 0xbcde);
        step(&mut backend, &mut cpu, &mut mem);
        assert_eq!(cpu.xmm[0], (0x2468a << 64) | 0x1579bc);
        step(&mut backend, &mut cpu, &mut mem);
        assert_eq!(cpu.xmm[0] >> 112, 0xbcde);
        cpu.regs[EDX] = 2 * PAGE - 8;
        mem.write_u32(cpu.regs[EDX], 64).unwrap();
        let before = cpu.clone();
        let fault = backend
            .run_blocks(&mut cpu, &mut mem, 1, u32::MAX)
            .unwrap_err();
        assert!(fault.contains("0x00002000"), "{fault}");
        assert_eq!(cpu.eip, 19);
        assert_eq!(cpu.xmm, before.xmm);
        assert_eq!(cpu.regs, before.regs);
        mem.protect(2 * PAGE, PAGE, RW).unwrap();
        step(&mut backend, &mut cpu, &mut mem);
        assert_eq!(cpu.xmm[0], 0);
        cpu.xmm[0] = u128::MAX;
        step(&mut backend, &mut cpu, &mut mem);
        assert_eq!(cpu.xmm[0], 0);
        assert_eq!(cpu.eflags, 0x202);
    }

    #[test]
    fn sse2_convert_signed_dwords_and_round_with_mxcsr() {
        let mut mem = Memory::new(PAGE as usize).unwrap();
        mem.protect(0, PAGE, RW | EXEC).unwrap();
        mem.write(
            0,
            &[
                0xf3, 0x0f, 0xe6, 0xc0, 0xf2, 0x0f, 0xe6, 0xc0, 0x66, 0x0f, 0xe6, 0xc0,
            ],
        )
        .unwrap();
        let mut cpu = Cpu::default();
        cpu.xmm[0] = pack_u32([u32::MAX, 123, 456, 789]);
        Interpreter.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(f64_lanes(cpu.xmm[0]), [-1.0, 123.0]);
        cpu.xmm[0] = pack_f64([2.5, -3.5]);
        Interpreter.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(u32_lanes(cpu.xmm[0]), [2, (-4i32) as u32, 0, 0]);
        cpu.xmm[0] = pack_f64([f64::NAN, 4.99]);
        Interpreter.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(u32_lanes(cpu.xmm[0]), [0x8000_0000, 4, 0, 0]);
        assert_eq!(to_dword(-2.5, 1 << 13, false), (-3i32) as u32);
        assert_eq!(to_dword(2.5, 2 << 13, false), 3);
    }

    #[test]
    fn packed_conversions_round_into_mmx_and_fault_before_changing_tags() {
        let mut mem = Memory::new(2 * PAGE as usize).unwrap();
        mem.protect(0, PAGE, RW | EXEC).unwrap();
        mem.write(
            0,
            &[
                0x0f, 0x2d, 0xd2, // cvtps2pi mm2,xmm2
                0x0f, 0x2c, 0xc2, // cvttps2pi mm0,xmm2
                0x0f, 0x77, // emms
                0x66, 0x0f, 0x2d, 0x0f, // cvtpd2pi mm1,[edi]
                0x66, 0x0f, 0x2c, 0x1f, // cvttpd2pi mm3,[edi]
            ],
        )
        .unwrap();
        let mut cpu = Cpu::default();
        cpu.regs[EDI] = PAGE;
        cpu.mxcsr |= 1 << 13; // round down
        cpu.xmm[2] = pack_f32([1.9, -2.1, 42., 43.]);
        let mut backend = BlockInterpreter::default();
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(cpu.fpu.slots[2].to_bits(), 0xffff_fffd_0000_0001);
        assert_eq!(cpu.fpu.valid, 0xff);
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(cpu.fpu.slots[0].to_bits(), 0xffff_fffe_0000_0001);
        backend.step(&mut cpu, &mut mem).unwrap();
        assert!(backend.step(&mut cpu, &mut mem).is_err());
        assert_eq!(cpu.eip, 8);
        assert_eq!(cpu.fpu.valid, 0);
        mem.protect(PAGE, PAGE, RW).unwrap();
        mem.write(PAGE, &pack_f64([-3.5, f64::NAN]).to_le_bytes())
            .unwrap();
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(cpu.fpu.slots[1].to_bits(), 0x8000_0000_ffff_fffc);
        backend.step(&mut cpu, &mut mem).unwrap();
        assert_eq!(cpu.fpu.slots[3].to_bits(), 0x8000_0000_ffff_fffd);
    }

    #[test]
    fn streaming_stores_are_checked_and_atomic() {
        let bits = 0xffff_ffff_7fc0_0123_8000_0000_0123_4567_u128;
        for store in [
            &[0x0f, 0x2b, 0x07][..],   // movntps [edi], xmm0
            &[0x66, 0x0f, 0x2b, 0x07], // movntpd
            &[0x66, 0x0f, 0xe7, 0x07], // movntdq
        ] {
            let mut mem = Memory::new(8192).unwrap();
            mem.protect(0, 8192, 7).unwrap();
            mem.write(0, store).unwrap();
            mem.write(store.len() as u32, &[0x0f, 0xae, 0xf8]).unwrap(); // sfence
            let mut cpu = Cpu::default();
            cpu.xmm[0] = bits;
            let mut backend = BlockInterpreter::default();
            for (addr, perm) in [(4097, 3), (4096, 1)] {
                mem.protect(4096, 4096, perm).unwrap();
                cpu.regs[EDI] = addr;
                let before = cpu.snapshot();
                let err = backend
                    .run_blocks(&mut cpu, &mut mem, 1, 0x7eff_0000)
                    .unwrap_err();
                assert!(
                    err.contains("access violation") && err.contains("required 0x2"),
                    "{err}"
                );
                assert_eq!(cpu.snapshot(), before);
                assert_eq!(mem.bytes(4096, 32).unwrap(), &[0; 32]);
            }
            mem.protect(4096, 4096, 3).unwrap();
            assert_eq!(
                backend
                    .run_blocks(&mut cpu, &mut mem, 2, 0x7eff_0000)
                    .unwrap(),
                2
            );
            assert_eq!(mem.bytes(4096, 16).unwrap(), &bits.to_le_bytes());
            assert_eq!(cpu.xmm[0], bits);
            assert_eq!(cpu.eip, store.len() as u32 + 3);
        }
    }
}
