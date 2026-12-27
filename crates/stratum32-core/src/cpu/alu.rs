use super::*;
use iced_x86::{ConditionCode as C, Mnemonic::*};

pub(super) const CF: u32 = 1;
pub(super) const PF: u32 = 4;
pub(super) const AF: u32 = 16;
pub(super) const ZF: u32 = 64;
pub(super) const SF: u32 = 128;
pub(super) const DF: u32 = 1024;
pub(super) const OF: u32 = 2048;

#[inline(always)]
pub(super) fn shift_fast(eflags: &mut u32, kind: u8, width: usize, lhs: u32, n: u32) -> u32 {
    let n = n & 31;
    let m = mask(width);
    let a = lhs & m;
    if n == 0 {
        return a;
    }
    let bits = width as u32 * 8;
    let sign = 1u32 << (bits - 1);
    let (v, cf) = match kind {
        0 => {
            let cf = n <= bits && ((a >> (bits - n)) & 1 != 0);
            let v = if n >= bits { 0 } else { (a << n) & m };
            (v, cf)
        }
        1 => {
            let cf = n <= bits && ((a >> (n - 1)) & 1 != 0);
            let v = if n >= bits { 0 } else { a >> n };
            (v, cf)
        }
        _ => {
            let sa = signed(a, width);
            if n >= bits {
                (if sa < 0 { m } else { 0 }, sa < 0)
            } else {
                ((sa >> n) as u32 & m, (sa >> (n - 1)) & 1 != 0)
            }
        }
    };
    let mut f = *eflags & !(CF | SF | ZF | PF | if n == 1 { OF } else { 0 });
    if cf {
        f |= CF;
    }
    if n == 1 && ((v ^ a) & sign != 0) {
        f |= OF;
    }
    if v & sign != 0 {
        f |= SF;
    }
    if v == 0 {
        f |= ZF;
    }
    if (v as u8).count_ones() & 1 == 0 {
        f |= PF;
    }
    *eflags = f;
    v
}

pub(super) fn mask(width: usize) -> u32 {
    u32::MAX >> (32 - width * 8)
}
pub(super) fn signed(v: u32, width: usize) -> i32 {
    let shift = 32 - width * 8;
    ((v << shift) as i32) >> shift
}

impl Cpu {
    pub(super) fn flag(&self, bit: u32) -> bool {
        self.eflags & bit != 0
    }
    pub(super) fn set(&mut self, bit: u32, yes: bool) {
        if yes {
            self.eflags |= bit;
        } else {
            self.eflags &= !bit;
        }
    }
    pub(super) fn condition(&self, c: C) -> bool {
        let carry = self.flag(CF);
        let zero = self.flag(ZF);
        let less = self.flag(SF) != self.flag(OF);
        match c {
            C::e => zero,
            C::ne => !zero,
            C::b => carry,
            C::ae => !carry,
            C::be => carry || zero,
            C::a => !carry && !zero,
            C::s => self.flag(SF),
            C::ns => !self.flag(SF),
            C::o => self.flag(OF),
            C::no => !self.flag(OF),
            C::p => self.flag(PF),
            C::np => !self.flag(PF),
            C::l => less,
            C::ge => !less,
            C::le => less || zero,
            C::g => !less && !zero,
            C::None => false,
        }
    }
    pub(super) fn szp(&mut self, v: u32, sign: u32) {
        self.set(SF, v & sign != 0);
        self.set(ZF, v == 0);
        self.set(PF, (v as u8).count_ones() & 1 == 0);
    }
    pub(super) fn alu(&mut self, op: Mnemonic, width: usize, lhs: u32, rhs: u32) -> u32 {
        let m = mask(width);
        let sign = 1 << (width * 8 - 1);
        let (a, b) = (lhs & m, rhs & m);
        let carry = (matches!(op, Adc | Sbb) && self.flag(CF)) as u64;
        let v = match op {
            Add | Adc | Inc => {
                let wide = a as u64 + b as u64 + carry;
                let v = wide as u32 & m;
                if op != Inc {
                    self.set(CF, wide > m as u64);
                }
                self.set(OF, !(a ^ b) & (a ^ v) & sign != 0);
                self.set(AF, (a ^ b ^ v) & 16 != 0);
                v
            }
            Sub | Sbb | Cmp | Dec | Neg => {
                let v = a.wrapping_sub(b).wrapping_sub(carry as u32) & m;
                if op != Dec {
                    self.set(CF, (a as u64) < b as u64 + carry);
                }
                self.set(OF, (a ^ b) & (a ^ v) & sign != 0);
                self.set(AF, (a ^ b ^ v) & 16 != 0);
                v
            }
            And | Or | Xor | Test => {
                self.set(CF | OF, false);
                match op {
                    Xor => a ^ b,
                    Or => a | b,
                    _ => a & b,
                }
            }
            Shl | Shr | Sar => {
                let n = b & 31;
                if n == 0 {
                    return a;
                }
                let bits = width as u32 * 8;
                let v = match op {
                    Shl => {
                        let cf = if n <= bits {
                            (a >> (bits - n)) & 1 != 0
                        } else {
                            false
                        };
                        self.set(CF, cf);
                        if n >= bits {
                            0
                        } else {
                            (a << n) & m
                        }
                    }
                    Shr => {
                        let cf = if n <= bits {
                            (a >> (n - 1)) & 1 != 0
                        } else {
                            false
                        };
                        self.set(CF, cf);
                        if n >= bits {
                            0
                        } else {
                            a >> n
                        }
                    }
                    _ => {
                        let sa = signed(a, width);
                        if n >= bits {
                            self.set(CF, sa < 0);
                            if sa < 0 {
                                m
                            } else {
                                0
                            }
                        } else {
                            self.set(CF, (sa >> (n - 1)) & 1 != 0);
                            (sa >> n) as u32 & m
                        }
                    }
                };
                if n == 1 {
                    self.set(OF, (v ^ a) & sign != 0);
                }
                v
            }
            _ => unreachable!("non-ALU mnemonic"),
        };
        self.szp(v, sign);
        v
    }
    pub(super) fn imul(&mut self, a: u32, b: u32, width: usize) -> u32 {
        let product = signed(a, width) as i64 * signed(b, width) as i64;
        self.set(OF | CF, product != signed(product as u32, width) as i64);
        product as u32
    }
}
