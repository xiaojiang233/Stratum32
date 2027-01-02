//! Use the same circular eight-slot f64 stack as Cpu::float. Slot values
//! live in private scratch; TOP, valid bits and counters stay in locals.
use super::*;
use Kind::*;

const STATUS: u32 = DISPATCH + 1;
const VALID: u32 = STATUS + 1;
const COUNT: u32 = VALID + 1;
const DST: u32 = COUNT + 1;
const SRC: u32 = DST + 1;
pub(super) const LAST_I32: u32 = SRC;
const A: u32 = LAST_I32 + 1;
const B: u32 = A + 1;
const VALUES: MemArg = MemArg {
    offset: (pages::FP_BASE * 4) as u64,
    align: 3,
    memory_index: 0,
};

pub(super) fn supports(op: &Op) -> bool {
    matches!(
        op.k,
        FldM32
            | FldM64
            | FldSt
            | Fldz
            | Fld1
            | FildM32
            | FildM64
            | FstM32
            | FstpM32
            | FstpM64
            | FstSt
            | FstpSt
            | FopM32
            | FopM64
            | FcomSt
            | FopSt
            | FcomM32
            | FcomM64
            | Fxch
            | Ffree
            | Fchs
            | Fabs
            | Fsqrt
            | FnstswAx
    )
}

pub(super) fn begin(i: &mut InstructionSink) {
    for (word, local) in [(pages::FP_STATUS, STATUS), (pages::FP_VALID, VALID)] {
        i.i32_const(0)
            .i32_load(slot(GPR + word as u32))
            .local_set(local);
    }
}

pub(super) fn finish(i: &mut InstructionSink) {
    for (word, local) in [
        (pages::FP_STATUS, STATUS),
        (pages::FP_VALID, VALID),
        (pages::FP_OPS, COUNT),
    ] {
        i.i32_const(0)
            .local_get(local)
            .i32_store(slot(GPR + word as u32));
    }
}

fn index(i: &mut InstructionSink, n: u8, local: u32) {
    i.local_get(STATUS)
        .i32_const(11)
        .i32_shr_u()
        .i32_const(n.into())
        .i32_add()
        .i32_const(7)
        .i32_and()
        .local_set(local);
}

fn mask_at(i: &mut InstructionSink, local: u32) {
    i.i32_const(1).local_get(local).i32_shl();
}

fn address(i: &mut InstructionSink, local: u32) {
    i.local_get(local).i32_const(3).i32_shl();
}

fn push(op: &Op) -> bool {
    matches!(
        op.k,
        FldM32 | FldM64 | FldSt | Fldz | Fld1 | FildM32 | FildM64
    )
}

// Check every source and the free slot for a push before the memory
// guard marks anything dirty. Retry the exact instruction for the error.
pub(super) fn check(i: &mut InstructionSink, op: &Op, ip: u32, retired: u32, exit: u32) {
    if matches!(op.k, FnstswAx | Ffree) {
        return;
    }
    let dst = if push(op) {
        7
    } else if matches!(op.k, FopSt) {
        op.r
    } else {
        0
    };
    index(i, dst, DST);
    mask_at(i, DST);
    i.local_get(VALID).i32_and();
    if !push(op) {
        i.i32_eqz();
    }
    if matches!(op.k, FldSt | FopSt | FcomSt | Fxch) {
        let source = if matches!(op.k, FopSt | FcomSt) {
            op.b
        } else {
            op.r
        };
        index(i, source, SRC);
        mask_at(i, SRC);
        i.local_get(VALID).i32_and().i32_eqz().i32_or();
    }
    i.if_(Empty)
        .i32_const(0)
        .i32_const(1)
        .i32_store(slot(GPR + pages::RETRY_OP as u32));
    side_exit(i, ip, retired, exit);
    i.end();
}

fn mark_valid(i: &mut InstructionSink, local: u32) {
    mask_at(i, local);
    i.local_get(VALID).i32_or().local_set(VALID);
}

fn pop(i: &mut InstructionSink) {
    index(i, 0, DST);
    mask_at(i, DST);
    i.i32_const(-1)
        .i32_xor()
        .local_get(VALID)
        .i32_and()
        .local_set(VALID);
    i.local_get(STATUS)
        .i32_const(!0x3800)
        .i32_and()
        .local_get(DST)
        .i32_const(1)
        .i32_add()
        .i32_const(7)
        .i32_and()
        .i32_const(11)
        .i32_shl()
        .i32_or()
        .local_set(STATUS);
}

fn operand(i: &mut InstructionSink, op: &Op) {
    match op.k {
        FopSt | FcomSt => {
            address(i, SRC);
            i.f64_load(VALUES);
        }
        FopM64 | FcomM64 => {
            i.local_get(ADDR).f64_load(memory::DATA);
        }
        FopM32 | FcomM32 => {
            i.local_get(ADDR).f32_load(memory::DATA).f64_promote_f32();
        }
        _ => unreachable!(),
    }
}

pub(super) fn emit(i: &mut InstructionSink, op: &Op) {
    use memory::DATA;
    match op.k {
        FldM32 | FldM64 | FldSt | Fldz | Fld1 | FildM32 | FildM64 => {
            address(i, DST);
            match op.k {
                FldM32 => i.local_get(ADDR).f32_load(DATA).f64_promote_f32(),
                FldM64 => i.local_get(ADDR).f64_load(DATA),
                FildM32 => i.local_get(ADDR).i32_load(DATA).f64_convert_i32_s(),
                FildM64 => i.local_get(ADDR).i64_load(DATA).f64_convert_i64_s(),
                FldSt => {
                    address(i, SRC);
                    i.f64_load(VALUES)
                }
                Fldz => i.f64_const(0.0.into()),
                _ => i.f64_const(1.0.into()),
            };
            i.f64_store(VALUES);
            mark_valid(i, DST);
            i.local_get(STATUS)
                .i32_const(!0x3a00)
                .i32_and()
                .local_get(DST)
                .i32_const(11)
                .i32_shl()
                .i32_or()
                .local_set(STATUS);
        }
        FstM32 | FstpM32 | FstpM64 => {
            i.local_get(ADDR);
            address(i, DST);
            i.f64_load(VALUES);
            if matches!(op.k, FstpM64) {
                i.f64_store(DATA);
            } else {
                i.f32_demote_f64().f32_store(DATA);
            }
        }
        FstSt | FstpSt => {
            index(i, op.r, SRC);
            address(i, SRC);
            address(i, DST);
            i.f64_load(VALUES).f64_store(VALUES);
            mark_valid(i, SRC);
        }
        FopM32 | FopM64 | FopSt => {
            address(i, DST);
            // Reverse the operands, not the sign of the result: +0 - +0 is +0.
            if op.sub() == 4 {
                operand(i, op);
                address(i, DST);
                i.f64_load(VALUES).f64_sub();
            } else {
                address(i, DST);
                i.f64_load(VALUES);
                operand(i, op);
                match op.sub() {
                    0 => i.f64_add(),
                    1 => i.f64_sub(),
                    2 => i.f64_mul(),
                    _ => i.f64_div(),
                };
            }
            i.f64_store(VALUES);
        }
        Ffree => {
            index(i, op.r, DST);
            mask_at(i, DST);
            i.i32_const(-1)
                .i32_xor()
                .local_get(VALID)
                .i32_and()
                .local_set(VALID);
        }
        Fxch => {
            address(i, DST);
            i.f64_load(VALUES).local_set(A);
            address(i, DST);
            address(i, SRC);
            i.f64_load(VALUES).f64_store(VALUES);
            address(i, SRC);
            i.local_get(A).f64_store(VALUES);
        }
        Fchs | Fabs | Fsqrt => {
            address(i, DST);
            address(i, DST);
            i.f64_load(VALUES);
            match op.k {
                Fchs => i.f64_neg(),
                Fabs => i.f64_abs(),
                _ => i.f64_sqrt(),
            }
            .f64_store(VALUES);
            i.local_get(STATUS)
                .i32_const(!0x400)
                .i32_and()
                .local_set(STATUS);
        }
        FcomM32 | FcomM64 | FcomSt => {
            address(i, DST);
            i.f64_load(VALUES).local_set(A);
            operand(i, op);
            i.local_set(B);
            // Compare unordered, equal, below, above in that order.
            i.local_get(STATUS)
                .i32_const(!0x4700)
                .i32_and()
                .i32_const(0x4500)
                .i32_const(0x4000)
                .i32_const(0x100)
                .i32_const(0)
                .local_get(A)
                .local_get(B)
                .f64_lt()
                .select()
                .local_get(A)
                .local_get(B)
                .f64_eq()
                .select()
                .local_get(A)
                .local_get(A)
                .f64_ne()
                .local_get(B)
                .local_get(B)
                .f64_ne()
                .i32_or()
                .select()
                .i32_or()
                .local_set(STATUS);
        }
        FnstswAx => {
            i.local_get(STATUS);
            write_reg(i, GPR, 2);
        }
        _ => unreachable!(),
    }
    if matches!(op.k, FstpM32 | FstpM64 | FstpSt)
        || (matches!(op.k, FopSt) && op.s & 1 != 0)
        || (matches!(op.k, FcomM32 | FcomM64 | FcomSt) && op.r != 0)
    {
        pop(i);
        if matches!(op.k, FcomSt) && op.r == 2 {
            pop(i);
        }
    }
    i.local_get(COUNT).i32_const(1).i32_add().local_set(COUNT);
}
