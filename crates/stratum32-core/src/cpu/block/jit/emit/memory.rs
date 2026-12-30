use super::*;
use crate::memory::{READ, WRITE};

fn field(word: usize) -> MemArg {
    MemArg {
        align: 2,
        memory_index: 0,
        offset: ((pages::TABLE + word) * 4) as u64,
    }
}

// Exactly Op::ea's 32-bit wraparound, including SIB and FS overrides.
pub(super) fn address(i: &mut InstructionSink, op: &Op) {
    let (base, index) = (op.b & 15, op.b >> 4);
    i.i32_const(op.disp as i32);
    if base < 8 {
        i.local_get(GPR + base as u32).i32_add();
    }
    if index < 8 {
        i.local_get(GPR + index as u32)
            .i32_const((op.s & 3) as i32)
            .i32_shl()
            .i32_add();
    }
    if op.s & 4 != 0 {
        i.local_get(FS).i32_add();
    }
}

pub(super) fn guard(i: &mut InstructionSink, op: &Op, ip: u32, retired: u32, exit: u32) {
    use Kind::*;
    let write = match op.k {
        MovMR | MovMI | Stos | IncM | DecM | PushR | PushI | FstM32 | FstpM32 | FstpM64 => true,
        AluMR | AluMI => !matches!(op.sub(), 2 | 6), // CMP and TEST
        _ => false,
    };
    let width = match op.k {
        Xlat => {
            i.local_get(GPR + crate::cpu::EBX as u32)
                .local_get(GPR)
                .i32_const(255)
                .i32_and()
                .i32_add();
            1
        }
        PushR | PushI => {
            i.local_get(SP).i32_const(4).i32_sub();
            4
        }
        PopR => {
            i.local_get(SP);
            4
        }
        _ => {
            address(i, op);
            match op.k {
                FldM64 | FildM64 | FstpM64 | FcomM64 => 8,
                FldM32 | FildM32 | FstM32 | FstpM32 | FopM32 | FcomM32 => 4,
                _ => op.w(),
            }
        }
    };
    // Select one candidate by guest page, then check the full tag, the
    // permission and the LAST operand byte before modifying any guest state.
    // Unsigned subtraction rejects addresses below the span, including an
    // alias from a different page with the same index. An empty slot has
    // no access bits, so a zero length can never authorize a load/store.
    let shift = (pages::ENTRY * 4).trailing_zeros();
    i.local_tee(ADDR)
        .i32_const(12 - shift as i32)
        .i32_shr_u()
        .i32_const(((pages::SLOTS - 1) << shift) as i32)
        .i32_and()
        .local_tee(SLOT)
        .i32_load(field(1))
        .local_tee(RHS)
        .i32_const(if write { WRITE } else { READ } as i32)
        .i32_and()
        .i32_eqz()
        .local_get(ADDR)
        .local_get(SLOT)
        .i32_load(field(0))
        .i32_sub()
        .local_tee(LHS)
        .local_get(RHS)
        .i32_const(-4)
        .i32_and()
        .i32_const(width as i32)
        .i32_sub()
        .i32_gt_u()
        .i32_or()
        .if_(Empty);
    // Report the aligned line (never INVALID, even for EA = 0xffffffff).
    i.local_get(ADDR)
        .i32_const(-(pages::LINE as i32))
        .i32_and()
        .local_set(MISS);
    side_exit(i, ip, retired, exit);
    i.end();

    if write {
        i.local_get(SLOT)
            .i32_const(1)
            .local_tee(DIRTY)
            .i32_store(field(3));
    }
    // Only a checked relative offset enters a scratch address.
    i.local_get(LHS)
        .local_get(SLOT)
        .i32_load(field(2))
        .i32_add()
        .local_set(ADDR);
}

pub(super) const DATA: MemArg = MemArg {
    align: 0,
    memory_index: 0,
    offset: (pages::HEADER * 4) as u64,
};

pub(super) fn load(i: &mut InstructionSink, width: usize, signed: bool) {
    i.local_get(ADDR);
    match (width, signed) {
        (1, false) => i.i32_load8_u(DATA),
        (1, true) => i.i32_load8_s(DATA),
        (2, false) => i.i32_load16_u(DATA),
        (2, true) => i.i32_load16_s(DATA),
        _ => i.i32_load(DATA),
    };
}

pub(super) fn store(i: &mut InstructionSink, width: usize) {
    match width {
        1 => i.i32_store8(DATA),
        2 => i.i32_store16(DATA),
        _ => i.i32_store(DATA),
    };
}
