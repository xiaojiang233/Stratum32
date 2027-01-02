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
        MovMR | MovMI | Stos | ShiftMI | IncM | DecM | PushR | PushI | FstM32 | FstpM32
        | FstpM64 => true,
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
        Leave => {
            i.local_get(GPR + crate::cpu::EBP as u32);
            4
        }
        PopR | Ret => {
            i.local_get(SP);
            4
        }
        _ => {
            address(i, op);
            match op.k {
                FldM64 | FildM64 | FstpM64 | FopM64 | FcomM64 => 8,
                CmovRM | ImulRM | DivM | FldM32 | FildM32 | FstM32 | FstpM32 | FopM32 | FcomM32 => {
                    4
                }
                _ => op.w(),
            }
        }
    };
    check(i, width, write, ip, retired, exit);
}

// Consume a guest address. On a miss neither the faulting instruction
// nor any later operation has modified architectural state.
fn check(i: &mut InstructionSink, width: usize, write: bool, ip: u32, retired: u32, exit: u32) {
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
    // Only a demand-paged call can populate or widen a slot. The host
    // rejects collisions, crossing operands, and insufficient permissions.
    i.local_get(ADDR)
        .i32_const(width as i32)
        .i32_const(write as i32)
        .call(0)
        .i32_eqz()
        .if_(Empty);
    // Report the aligned line (never INVALID, even for EA = 0xffffffff).
    i.local_get(ADDR)
        .i32_const(-(pages::LINE as i32))
        .i32_and()
        .local_set(MISS);
    side_exit(i, ip, retired, exit + 1);
    i.end();
    // A refill can map a tile starting partway through the guest page.
    i.local_get(ADDR)
        .local_get(SLOT)
        .i32_load(field(0))
        .i32_sub()
        .local_set(LHS);
    i.end();

    if write {
        i.local_get(SLOT)
            .i32_const(1)
            .local_tee(DIRTY)
            .i32_store(field(3));
    } else {
        // The low byte is the writeback bit. Mark reads in another byte
        // so a later load cannot accidentally cancel a previous store.
        let mut seen = field(3);
        seen.offset += 1;
        seen.align = 0;
        i.local_get(SLOT).i32_const(1).i32_store8(seen);
    }
    // Only a checked relative offset enters a scratch address.
    i.local_get(LHS)
        .local_get(SLOT)
        .i32_load(field(2))
        .i32_add()
        .local_set(ADDR);
}

// Evaluate a memory source before touching ESP, including CALL [esp].
// A second guard can miss, so keep the value in a local until both succeed.
pub(super) fn transfer(
    i: &mut InstructionSink,
    op: &Op,
    ip: u32,
    next_ip: u32,
    retired: u32,
    exit: u32,
) {
    use Kind::*;
    if !matches!(op.k, CallRel) {
        if matches!(op.k, PushM) || op.r >= 8 {
            address(i, op);
            check(i, 4, false, ip, retired, exit);
            load(i, 4, false);
        } else {
            i.local_get(GPR + u32::from(op.r));
        }
        i.local_set(if matches!(op.k, PushM) { RES } else { IP });
    }
    if !matches!(op.k, JmpInd) {
        i.local_get(SP).i32_const(4).i32_sub();
        check(i, 4, true, ip, retired, exit);
        i.local_get(ADDR);
        if matches!(op.k, PushM) {
            i.local_get(RES);
        } else {
            i.i32_const(next_ip as i32);
        }
        store(i, 4);
        i.local_get(SP).i32_const(4).i32_sub().local_set(SP);
    }
    if matches!(op.k, PushM) || (matches!(op.k, CallInd | JmpInd) && op.r >= 8) {
        i.local_get(ACCESSES)
            .i32_const(1)
            .i32_add()
            .local_set(ACCESSES);
    }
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
