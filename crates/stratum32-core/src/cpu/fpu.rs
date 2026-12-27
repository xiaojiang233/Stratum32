use super::*;
use iced_x86::Mnemonic::*;
#[derive(Clone, Debug)]
pub struct Fpu {
    pub(super) slots: [f64; 8],
    pub(super) valid: u8,
    pub status: u16,
    pub control: u16,
}
impl Default for Fpu {
    fn default() -> Self {
        Self {
            slots: [0.; 8],
            valid: 0,
            status: 0,
            control: 0x37f,
        }
    }
}
impl Fpu {
    pub(super) fn idx(&self, n: usize) -> usize {
        ((self.status >> 11) as usize + n) & 7
    }
    pub fn get(&self, n: usize) -> Result<f64> {
        let k = self.idx(n);
        if self.valid & (1 << k) == 0 {
            return Err(format!("empty x87 ST({n})"));
        }
        Ok(self.slots[k])
    }
    pub(super) fn set(&mut self, n: usize, v: f64) {
        let k = self.idx(n);
        self.slots[k] = v;
        self.valid |= 1 << k;
    }
    pub(crate) fn push(&mut self, v: f64) -> Result<()> {
        let k = self.idx(7);
        if self.valid & (1 << k) != 0 {
            return Err("x87 stack overflow".into());
        }
        self.status = (self.status & !0x3a00) | ((k as u16) << 11);
        self.set(0, v);
        Ok(())
    }
    pub(super) fn pop(&mut self) {
        self.valid &= !(1 << self.idx(0));
        self.status = (self.status & !0x3800) | ((self.idx(1) as u16) << 11);
    }
    fn round(&self, x: f64) -> f64 {
        match (self.control >> 10) & 3 {
            0 => x.round_ties_even(),
            1 => x.floor(),
            2 => x.ceil(),
            _ => x.trunc(),
        }
    }
}
impl Cpu {
    pub(super) fn float(&mut self, m: &mut Memory, i: &Instruction) -> Result<()> {
        let op = i.mnemonic();
        let mem = i.op0_kind() == OpKind::Memory;
        let p = if mem { self.address(i, 0)? } else { 0 };
        let size = i.memory_size().size();
        let st = |n: u32| i.op_register(n).number();
        let f = &mut self.fpu;
        let read = |f: &Fpu, integer: bool| -> Result<f64> {
            if !mem {
                return f.get(st(i.op_count().saturating_sub(1)));
            }
            Ok(match (integer, size) {
                (true, 2) => m.read_u16(p)? as i16 as f64,
                (true, 4) => m.read_u32(p)? as i32 as f64,
                (true, 8) => i64::from_le_bytes(m.bytes(p, 8)?.try_into().unwrap()) as f64,
                (false, 4) => f32::from_bits(m.read_u32(p)?) as f64,
                (false, 8) => f64::from_le_bytes(m.bytes(p, 8)?.try_into().unwrap()),
                (false, 10) => {
                    let significand = u64::from_le_bytes(m.bytes(p, 8)?.try_into().unwrap());
                    let se = m.read_u16(p + 8)?;
                    let factor = if se & 0x8000 != 0 { -1. } else { 1. };
                    factor * significand as f64 * (2f64).powi((se & 0x7fff) as i32 - 16383 - 63)
                }
                _ => return Err(format!("unsupported x87 input width {size}")),
            })
        };
        match op {
            Wait => {}
            Ffree => f.valid &= !(1 << f.idx(st(0))),
            Fninit => *f = Fpu::default(),
            Fnclex => f.status &= 0x7f00,
            Fldcw => f.control = m.read_u16(p)?,
            Fnstcw => m.write_u16(p, f.control)?,
            Fnstsw => {
                let sw = f.status;
                self.write(m, i, 0, sw as u32)?;
            }
            Fld | Fild => f.push(read(f, op == Fild)?)?,
            Fld1 => f.push(1.)?,
            Fldz => f.push(0.)?,
            Fldpi => f.push(std::f64::consts::PI)?,
            Fxch => {
                let n = st(i.op_count() - 1);
                let (a, b) = (f.get(0)?, f.get(n)?);
                f.set(n, a);
                f.set(0, b);
            }
            Fst | Fstp => {
                let v = f.get(0)?;
                if !mem {
                    f.set(st(0), v)
                } else {
                    match size {
                        4 => m.write(p, &(v as f32).to_le_bytes())?,
                        8 => m.write(p, &v.to_le_bytes())?,
                        10 => {
                            let bits = v.to_bits();
                            let exponent = (bits >> 52) & 2047;
                            let se = ((bits >> 63) as u16 * 0x8000)
                                | match exponent {
                                    0 => 0,
                                    2047 => 32767,
                                    _ => exponent as u16 + 15360,
                                };
                            let significand = if v == 0. { 0 } else { (bits << 11) | (1 << 63) };
                            m.write(p, &significand.to_le_bytes())?;
                            m.write_u16(p + 8, se)?;
                        }
                        _ => return Err("unsupported x87 store width".into()),
                    }
                }
                if op == Fstp {
                    f.pop()
                }
            }
            Fist | Fistp => {
                let v = f.round(f.get(0)?);
                let limit = (2f64).powi((size * 8 - 1) as i32);
                let v = if v.is_nan() || v < -limit || v >= limit {
                    f.status |= 1;
                    -limit
                } else {
                    v
                };
                m.write(p, &(v as i64).to_le_bytes()[..size])?;
                if op == Fistp {
                    f.pop()
                }
            }
            Fcom | Fcomp | Fcompp | Fucom | Fucomp | Fucompp | Ftst | Ficom | Ficomp => {
                let a = f.get(0)?;
                let b = match op {
                    Ftst => 0.,
                    Fcompp | Fucompp => f.get(1)?,
                    _ => read(f, matches!(op, Ficom | Ficomp))?,
                };
                f.status = (f.status & !0x4700)
                    | if a.is_nan() || b.is_nan() {
                        0x4500
                    } else if a == b {
                        0x4000
                    } else if a < b {
                        0x100
                    } else {
                        0
                    };
                if matches!(op, Fcomp | Fucomp | Ficomp | Fcompp | Fucompp) {
                    f.pop()
                }
                if matches!(op, Fcompp | Fucompp) {
                    f.pop()
                }
            }
            Fadd | Faddp | Fiadd | Fsub | Fsubp | Fisub | Fsubr | Fsubrp | Fisubr | Fmul
            | Fmulp | Fimul | Fdiv | Fdivp | Fidiv | Fdivr | Fdivrp | Fidivr => {
                let dest = if mem { 0 } else { st(0) };
                let a = f.get(dest)?;
                let b = read(
                    f,
                    matches!(op, Fiadd | Fisub | Fisubr | Fimul | Fidiv | Fidivr),
                )?;
                f.set(
                    dest,
                    match op {
                        Fadd | Faddp | Fiadd => a + b,
                        Fsub | Fsubp | Fisub => a - b,
                        Fsubr | Fsubrp | Fisubr => b - a,
                        Fmul | Fmulp | Fimul => a * b,
                        Fdiv | Fdivp | Fidiv => a / b,
                        _ => b / a,
                    },
                );
                if matches!(op, Faddp | Fsubp | Fsubrp | Fmulp | Fdivp | Fdivrp) {
                    f.pop()
                }
            }
            Fpatan => {
                f.set(1, f.get(1)?.atan2(f.get(0)?));
                f.pop()
            }
            Fyl2x => {
                f.set(1, f.get(1)? * f.get(0)?.log2());
                f.pop()
            }
            F2xm1 => f.set(0, (f.get(0)? * std::f64::consts::LN_2).exp_m1()),
            Fscale => f.set(0, f.get(0)? * 2f64.powi(f.get(1)?.trunc() as i32)),
            Fldl2e => f.push(std::f64::consts::LOG2_E)?,
            Fldlg2 => f.push(std::f64::consts::LOG10_2)?,
            Fldln2 => f.push(std::f64::consts::LN_2)?,
            Fprem | Fprem1 => {
                let x = f.get(0)?;
                let y = f.get(1)?;
                let q = if op == Fprem {
                    (x / y).trunc()
                } else {
                    (x / y).round_ties_even()
                };
                f.set(0, x - q * y);
                let q = q as i64 as u16;
                f.status = (f.status & !0x4700) | ((q & 4) << 6) | ((q & 2) << 13) | ((q & 1) << 9);
            }
            Fxam => {
                f.status &= !0x4700;
                f.status |= match f.get(0) {
                    Err(_) => 0x4100,
                    Ok(v) => {
                        ((v.is_sign_negative() as u16) << 9)
                            | if v.is_nan() {
                                0x100
                            } else if v == 0. {
                                0x4000
                            } else if v.is_infinite() {
                                0x500
                            } else {
                                0x400
                            }
                    }
                };
            }
            Fptan => {
                f.set(0, f.get(0)?.tan());
                f.status &= !0x400;
                f.push(1.)?;
            }
            Fsin | Fcos | Fsincos | Fsqrt | Fabs | Fchs | Frndint => {
                let v = f.get(0)?;
                f.status &= !0x400;
                f.set(
                    0,
                    match op {
                        Fsin | Fsincos => v.sin(),
                        Fcos => v.cos(),
                        Fsqrt => v.sqrt(),
                        Fabs => v.abs(),
                        Fchs => -v,
                        _ => f.round(v),
                    },
                );
                if op == Fsincos {
                    f.push(v.cos())?;
                }
            }
            _ => return Err("unimplemented x87 instruction".into()),
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn run(code: &[u8]) -> (Cpu, Memory) {
        let mut m = Memory::new(4096).unwrap();
        m.protect(0, 4096, 7).unwrap();
        m.write(0, code).unwrap();
        let mut c = Cpu::default();
        c.regs[EBX] = 512;
        while c.eip < code.len() as u32 {
            Interpreter.step(&mut c, &mut m).unwrap()
        }
        (c, m)
    }
    #[test]
    fn ffree_keeps_top() {
        let (c, _) = run(&[0xd9, 0xe8, 0xd9, 0xee, 0xd9, 0xe8, 0xd9, 0xee, 0xdd, 0xc3]);
        assert_eq!(c.fpu.status >> 11 & 7, 4);
        assert!(c.fpu.get(3).is_err());
        assert_eq!(c.fpu.get(1).unwrap(), 1.);
    }
    #[test]
    fn x87_registers_and_pop() {
        // 1, 1, faddp, 1, fsubp
        let (c, _) = run(&[0xd9, 0xe8, 0xd9, 0xe8, 0xde, 0xc1, 0xd9, 0xe8, 0xde, 0xe9]);
        assert_eq!(c.fpu.get(0).unwrap(), 1.);
        let (c, _) = run(&[
            0xd9, 0xeb, 0xd9, 0xe8, 0xd9, 0xc9, 0xd9, 0xff, 0xda, 0xe9, 0xdf, 0xe0,
        ]);
        assert_eq!(c.regs[EAX] & 0x4500, 0x100);
        assert!(c.fpu.get(0).is_err());
    }
    #[test]
    fn x87_memory_and_rounding() {
        let (c, m) = run(&[
            0x9b, 0xd9, 0x3b, 0xd9, 0x2b, 0xd9, 0xeb, 0xdb, 0x5b, 4, 0xdb, 0x43, 4, 0xd9, 0xfa,
            0xdd, 0x5b, 8,
        ]);
        assert_eq!(m.read_u16(512).unwrap(), 0x37f);
        assert_eq!(m.read_u32(516).unwrap(), 3);
        assert_eq!(m.bytes(520, 8).unwrap(), &3f64.sqrt().to_le_bytes());
        assert!(c.fpu.get(0).is_err());
    }
}
