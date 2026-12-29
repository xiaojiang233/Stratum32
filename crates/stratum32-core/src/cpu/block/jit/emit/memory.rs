use super::*;
use crate::memory::PAGE;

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
        MovMR | MovMI | IncM | DecM | PushR | PushI => true,
        AluMR | AluMI => !matches!(op.sub(), 2 | 6), // CMP and TEST
        _ => false,
    };
    let width = match op.k {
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
            op.w()
        }
    };
    i.local_set(ADDR);
    let tag = if write {
        pages::WRITE_TAG
    } else {
        pages::READ_TAG
    };
    // A hit requires the entire operand inside one page. No address
    // addition before the check, so even 0xffffffff cannot wrap past it.
    i.block(Empty).block(Empty);
    if width > 1 {
        i.local_get(ADDR)
            .i32_const(PAGE as i32 - 1)
            .i32_and()
            .i32_const(PAGE as i32 - width as i32)
            .i32_gt_u()
            .br_if(0);
    }
    for s in 0..pages::SLOTS {
        i.i32_const(s as i32)
            .local_set(SLOT)
            .local_get(ADDR)
            .i32_const(12)
            .i32_shr_u()
            .local_get(1 + (tag + s) as u32)
            .i32_eq()
            .br_if(1);
    }
    i.end();
    // Miss before changing any state of this instruction. Rust commits
    // only earlier effects and retries the faulting EIP via Memory.
    i.local_get(ADDR)
        .i32_const(12)
        .i32_shr_u()
        .local_set(MISS)
        .i32_const(ip as i32)
        .local_set(IP)
        .local_get(RAN)
        .i32_const(retired as i32)
        .i32_add()
        .local_set(RAN)
        .br(exit + 1)
        .end();

    if write {
        i.local_get(DIRTY)
            .i32_const(1)
            .local_get(SLOT)
            .i32_shl()
            .i32_or()
            .local_set(DIRTY);
    }
    if !matches!(op.k, PushR | PushI | PopR) {
        i.local_get(ACCESSES)
            .i32_const(1)
            .i32_add()
            .local_set(ACCESSES);
    }
    // Only low 12 bits of the EA enter a Wasm address. Slot zero starts
    // one guest page beyond the header.
    i.local_get(ADDR)
        .i32_const(PAGE as i32 - 1)
        .i32_and()
        .local_get(SLOT)
        .i32_const(12)
        .i32_shl()
        .i32_or()
        .local_set(ADDR);
}

const DATA: MemArg = MemArg {
    align: 0,
    memory_index: 0,
    offset: PAGE as u64,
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
