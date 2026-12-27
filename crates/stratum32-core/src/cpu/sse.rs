//! Scalar and packed SSE / SSE2 operations on 128-bit XMM registers.
use super::*;
use Mnemonic::*;

fn is_xmm(r: Register) -> bool {
    (Register::XMM0..=Register::XMM7).contains(&r)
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
            OpKind::Register if is_xmm(i.op_register(n)) => Ok(self.xmm[i.op_register(n).number()]),
            OpKind::Register => Ok(self.read_reg(i.op_register(n))? as u128),
            OpKind::Memory => {
                let addr = self.address(i, n)?;
                match i.memory_size().size() {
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
                Cvtss2si => f32::from_bits(src as u32).round() as i32 as u32,
                Cvttss2si => f32::from_bits(src as u32) as i32 as u32,
                Cvtsd2si => f64::from_bits(src as u64).round() as i32 as u32,
                Cvttsd2si => f64::from_bits(src as u64) as i32 as u32,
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
            Pcmpeqb => {
                let ab = a.to_le_bytes();
                let bb = b.to_le_bytes();
                u128::from_le_bytes(std::array::from_fn(
                    |k| if ab[k] == bb[k] { 0xff } else { 0 },
                ))
            }
            Pcmpeqw => {
                let ab = a.to_le_bytes();
                let bb = b.to_le_bytes();
                let mut out = [0u8; 16];
                for k in (0..16).step_by(2) {
                    if ab[k..k + 2] == bb[k..k + 2] {
                        out[k] = 0xff;
                        out[k + 1] = 0xff;
                    }
                }
                u128::from_le_bytes(out)
            }
            Pcmpeqd => pack_u32(std::array::from_fn(|k| {
                if au[k] == bu[k] {
                    u32::MAX
                } else {
                    0
                }
            })),

            _ => return Err(format!("unsupported SSE instruction {op:?}")),
        };
        Ok(())
    }
}
