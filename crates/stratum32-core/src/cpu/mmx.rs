//! Packed integer lanes, sharing storage with the x87 register file.
use super::*;
use Mnemonic::*;
fn lanes(bits: u32, op: impl Fn(u32) -> u64) -> u64 {
    let mask = (1u64 << bits) - 1;
    (0..64 / bits).fold(0, |v, i| v | ((op(i) & mask) << (i * bits)))
}
pub(super) fn packed(op: Mnemonic, a: u64, b: u64) -> Result<u64> {
    let ub = |x: u64, i: u32| ((x >> (8 * i)) & 0xff) as i32;
    let sb = |x: u64, i: u32| (x >> (8 * i)) as i8 as i32;
    let uw = |x: u64, i: u32| ((x >> (16 * i)) & 0xffff) as i32;
    let w = |x: u64, i: u32| (x >> (16 * i)) as i16 as i32;
    let d = |x: u64, i: u32| (x >> (32 * i)) as i32;
    Ok(match op {
        Pand => a & b,
        Pandn => !a & b,
        Por => a | b,
        Pxor => a ^ b,
        Paddb => lanes(8, |i| (ub(a, i) + ub(b, i)) as u64),
        Psubb => lanes(8, |i| (ub(a, i) - ub(b, i)) as u64),
        Paddsb => lanes(8, |i| (sb(a, i) + sb(b, i)).clamp(-128, 127) as u64),
        Psubsb => lanes(8, |i| (sb(a, i) - sb(b, i)).clamp(-128, 127) as u64),
        Paddusb => lanes(8, |i| (ub(a, i) + ub(b, i)).min(255) as u64),
        Psubusb => lanes(8, |i| (ub(a, i) - ub(b, i)).max(0) as u64),
        Paddw => lanes(16, |i| (w(a, i) + w(b, i)) as u64),
        Psubw => lanes(16, |i| (w(a, i) - w(b, i)) as u64),
        Paddsw => lanes(16, |i| (w(a, i) + w(b, i)).clamp(-32768, 32767) as u64),
        Psubsw => lanes(16, |i| (w(a, i) - w(b, i)).clamp(-32768, 32767) as u64),
        Paddusw => lanes(16, |i| (uw(a, i) + uw(b, i)).min(65535) as u64),
        Psubusw => lanes(16, |i| (uw(a, i) - uw(b, i)).max(0) as u64),
        Paddd => lanes(32, |i| d(a, i).wrapping_add(d(b, i)) as u64),
        Paddq => a.wrapping_add(b),
        Psubq => a.wrapping_sub(b),
        Psubd => lanes(32, |i| d(a, i).wrapping_sub(d(b, i)) as u64),
        Pmullw => lanes(16, |i| (w(a, i) * w(b, i)) as u64),
        Pmulhw => lanes(16, |i| ((w(a, i) * w(b, i)) >> 16) as u64),
        Pmulhuw => lanes(16, |i| ((uw(a, i) as u64) * (uw(b, i) as u64)) >> 16),
        Pmaddwd => lanes(32, |i| {
            let mul = |j| w(a, j) * w(b, j);
            mul(2 * i).wrapping_add(mul(2 * i + 1)) as u64
        }),
        Pavgb => lanes(8, |i| ((ub(a, i) + ub(b, i) + 1) >> 1) as u64),
        Pavgw => lanes(16, |i| ((uw(a, i) + uw(b, i) + 1) >> 1) as u64),
        Pcmpeqb => lanes(8, |i| if ub(a, i) == ub(b, i) { 0xff } else { 0 }),
        Pcmpeqw => lanes(16, |i| if uw(a, i) == uw(b, i) { 0xffff } else { 0 }),
        Pcmpeqd => lanes(32, |i| if d(a, i) == d(b, i) { 0xffff_ffff } else { 0 }),
        Pcmpgtb => lanes(8, |i| if sb(a, i) > sb(b, i) { 0xff } else { 0 }),
        Pcmpgtw => lanes(16, |i| if w(a, i) > w(b, i) { 0xffff } else { 0 }),
        Pcmpgtd => lanes(32, |i| if d(a, i) > d(b, i) { 0xffff_ffff } else { 0 }),
        Psllq => {
            if b >= 64 {
                0
            } else {
                a << b
            }
        }
        Psrlq => {
            if b >= 64 {
                0
            } else {
                a >> b
            }
        }
        Psraw => lanes(16, |i| (w(a, i) >> b.min(15)) as u64),
        Psrad => lanes(32, |i| (d(a, i) >> b.min(31)) as u64),
        Psllw | Pslld | Psrlw | Psrld => {
            let bits = if matches!(op, Pslld | Psrld) { 32 } else { 16 };
            if b >= bits as u64 {
                0
            } else {
                lanes(bits, |i| {
                    let v = (a >> (bits * i)) & ((1 << bits) - 1);
                    if matches!(op, Psrlw | Psrld) {
                        v >> b
                    } else {
                        v << b
                    }
                })
            }
        }
        Packsswb => lanes(8, |i| {
            w(if i < 4 { a } else { b }, i % 4).clamp(-128, 127) as u64
        }),
        Packssdw => lanes(16, |i| {
            d(if i < 2 { a } else { b }, i % 2).clamp(-32768, 32767) as u64
        }),
        Packuswb => lanes(8, |i| {
            w(if i < 4 { a } else { b }, i % 4).clamp(0, 255) as u64
        }),
        Punpcklbw | Punpckhbw | Punpckhwd | Punpcklwd | Punpckhdq | Punpckldq => {
            let bits = match op {
                Punpcklbw | Punpckhbw => 8,
                Punpcklwd | Punpckhwd => 16,
                _ => 32,
            };
            let base = if matches!(op, Punpckhbw | Punpckhdq | Punpckhwd) {
                32
            } else {
                0
            };
            lanes(bits, |i| {
                (if i % 2 == 0 { a } else { b }) >> (base + bits * (i / 2))
            })
        }
        _ => return Err(format!("unsupported MMX {op:?}")),
    })
}
impl Cpu {
    pub(super) fn mmx(&mut self, m: &mut Memory, i: &Instruction) -> Result<()> {
        let mm = |r: Register| (Register::MM0..=Register::MM7).contains(&r);
        let op = i.mnemonic();
        if op == Emms {
            self.fpu.valid = 0;
            return Ok(());
        }
        let b = if mm(i.op1_register()) {
            self.fpu.slots[i.op1_register().number()].to_bits()
        } else if i.op1_kind() == OpKind::Memory && i.memory_size().size() == 8 {
            u64::from_le_bytes(m.bytes(self.address(i, 1)?, 8)?.try_into().unwrap())
        } else {
            self.read(m, i, 1)? as u64
        };
        if mm(i.op0_register()) {
            let reg = &mut self.fpu.slots[i.op0_register().number()];
            *reg = f64::from_bits(match op {
                Pinsrw => {
                    let shift = 16 * (i.immediate8() & 3);
                    (reg.to_bits() & !(0xffffu64 << shift)) | ((b as u16 as u64) << shift)
                }
                Movq => b,
                Movd => b as u32 as u64,
                _ => packed(op, reg.to_bits(), b)?,
            });
        } else if op == Movq && i.op0_kind() == OpKind::Memory {
            m.write(self.address(i, 0)?, &b.to_le_bytes())?
        } else if op == Pextrw {
            self.write(m, i, 0, (b >> (16 * (i.immediate8() & 3))) as u16 as u32)?
        } else if op == Movd {
            self.write(m, i, 0, b as u32)?
        } else {
            return Err("invalid MMX operand".into());
        }
        self.fpu.valid = 255;
        self.fpu.status &= !0x3800;
        Ok(())
    }
}
#[test]
fn mmx_lanes_and_saturation() {
    assert_eq!(
        packed(Pmaddwd, 0x00010002ffff0001, 0x0003000400020001).unwrap(),
        0x0000000bffffffff
    );
    assert_eq!(
        packed(Packuswb, 0xffff0000010000ff, 0x0001000200030004).unwrap(),
        0x010203040000ffff
    );
    assert_eq!(
        packed(Punpckhwd, 0x1234567800000000, 0x4321abcd00000000).unwrap(),
        0x43211234abcd5678
    );
    assert_eq!(
        packed(Psrad, 0x8000000000000001, 32).unwrap(),
        0xffffffff00000000
    );
    assert_eq!(
        packed(Pmulhw, 0x4000_8000_4000_ffff, 0x4000_8000_0004_0001).unwrap(),
        0x1000_4000_0001_ffff
    );
    assert_eq!(
        packed(Pmulhuw, 0xffff_8000_0000_0002, 0x0002_0004_ffff_8000).unwrap(),
        0x0001_0002_0000_0001
    );
    assert_eq!(
        packed(Pandn, 0x00ff_0f0f, 0xffff_00ff).unwrap(),
        0xff00_00f0
    );
    assert_eq!(
        packed(Paddusb, 0xfe_01_80_ff, 0x05_02_80_01).unwrap(),
        0xff_03_ff_ff
    );
    assert_eq!(
        packed(Psubusb, 0x05_01_80_00, 0x03_05_90_01).unwrap(),
        0x02_00_00_00
    );
    assert_eq!(
        packed(Pcmpgtw, 0x0005_fffe_0000_0002, 0x0003_ffff_0000_0002).unwrap(),
        0xffff_0000_0000_0000
    );
    assert_eq!(
        packed(Pcmpeqb, 0x01_02_03_04, 0x01_ff_03_00).unwrap(),
        0xff_ff_ff_ff_ff_00_ff_00
    );
    assert_eq!(
        packed(Psraw, 0x8000_7fff_0004_fffc, 1).unwrap(),
        0xc000_3fff_0002_fffe
    );
    assert_eq!(
        packed(Packsswb, 0x0100_ff00_007f_ff80, 0x0001_ffff_0002_0003).unwrap(),
        0x01_ff_02_03_7f_80_7f_80
    );
    assert_eq!(
        packed(Pavgb, 0x01_02_fe_ff, 0x02_04_ff_ff).unwrap(),
        0x02_03_ff_ff
    );
}
