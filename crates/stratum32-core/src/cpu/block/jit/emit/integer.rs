use super::*;

// Mirror shift_fast, including the defined emulator policy for counts
// beyond the operand width. CL is captured before a possible write to ECX.
pub(super) fn shift(i: &mut InstructionSink, op: &Op, reg: u32) {
    let variable = matches!(op.k, Kind::ShiftRC);
    let memory = matches!(op.k, Kind::ShiftMI);
    let width = op.w();
    let sign = (8 * width - 1) as i32;
    if variable {
        i.local_get(GPR + crate::cpu::ECX as u32)
            .i32_const(31)
            .i32_and()
            .local_tee(RHS)
            .if_(Empty);
    } else {
        i.i32_const((op.imm & 31) as i32).local_set(RHS);
    }
    if memory {
        memory::load(i, width, false);
    } else {
        i.local_get(reg);
        truncate(i, width);
    }
    if op.sub() == 2 {
        if width == 1 {
            i.i32_extend8_s();
        }
        if width == 2 {
            i.i32_extend16_s();
        }
    }
    i.local_tee(LHS).local_get(RHS);
    match op.sub() {
        0 => i.i32_shl(),
        1 => i.i32_shr_u(),
        _ => i.i32_shr_s(),
    };
    truncate(i, width);
    i.local_set(RES);
    if memory {
        i.local_get(ADDR).local_get(RES);
        memory::store(i, width);
    } else {
        i.local_get(RES);
        write_reg(i, reg, width);
    }

    // OF changes only for a single-bit shift. AF is preserved.
    i.local_get(RHS)
        .i32_const(1)
        .i32_eq()
        .if_(Empty)
        .local_get(FLAGS)
        .i32_const(!OF as i32)
        .i32_and()
        .local_get(LHS)
        .local_get(RES)
        .i32_xor()
        .i32_const(sign)
        .i32_shr_u()
        .i32_const(1)
        .i32_and()
        .i32_const(11)
        .i32_shl()
        .i32_or()
        .local_set(FLAGS)
        .end();
    i.local_get(FLAGS)
        .i32_const(!(CF | SF | ZF | PF) as i32)
        .i32_and();
    i.local_get(LHS).local_get(RHS).i32_const(1).i32_sub();
    match op.sub() {
        0 => i.i32_shl().i32_const(sign).i32_shr_u(),
        1 => i.i32_shr_u(),
        _ => i.i32_shr_s(),
    };
    i.i32_const(1).i32_and().i32_or();
    szp(i, sign);
    if variable {
        i.end();
    }
}

const WIDE: u32 = x87::LAST_I32 + 3; // follows the two f64 locals

// The unsigned quotient fits in EAX iff EDX < divisor. This also
// excludes zero, so the Wasm division cannot trap. Snapshot the divisor
// before writing either output (DIV EAX and DIV [edx] are legal).
pub(super) fn divide(i: &mut InstructionSink, op: &Op, reg: u32, ip: u32, retired: u32, exit: u32) {
    let hi = GPR + crate::cpu::EDX as u32;
    if matches!(op.k, Kind::DivM) {
        memory::load(i, 4, false);
    } else {
        i.local_get(reg);
    }
    i.local_tee(RHS)
        .local_get(hi)
        .i32_le_u()
        .if_(Empty)
        .i32_const(0)
        .i32_const(1)
        .i32_store(slot(GPR + pages::RETRY_OP as u32));
    side_exit(i, ip, retired, exit);
    i.end();
    i.local_get(hi)
        .i64_extend_i32_u()
        .i64_const(32)
        .i64_shl()
        .local_get(GPR)
        .i64_extend_i32_u()
        .i64_or()
        .local_tee(WIDE)
        .local_get(RHS)
        .i64_extend_i32_u()
        .i64_div_u()
        .i32_wrap_i64()
        .local_set(GPR)
        .local_get(WIDE)
        .local_get(RHS)
        .i64_extend_i32_u()
        .i64_rem_u()
        .i32_wrap_i64()
        .local_set(hi);
}

// Only the 32-bit, two/three operand forms reach this tier.
pub(super) fn imul(i: &mut InstructionSink, op: &Op, reg: u32) {
    let src = GPR + u32::from(op.b);
    i.local_get(if matches!(op.k, Kind::ImulRRI) {
        src
    } else {
        reg
    })
    .i64_extend_i32_s();
    match op.k {
        Kind::ImulRR => {
            i.local_get(src);
        }
        Kind::ImulRRI => {
            i.i32_const(op.imm as i32);
        }
        _ => memory::load(i, 4, false),
    }
    i.i64_extend_i32_s()
        .i64_mul()
        .local_tee(WIDE)
        .i32_wrap_i64()
        .local_tee(reg)
        .i64_extend_i32_s()
        .local_get(WIDE)
        .i64_ne()
        .i32_const((OF | CF) as i32)
        .i32_mul()
        .local_get(FLAGS)
        .i32_const(!(OF | CF) as i32)
        .i32_and()
        .i32_or()
        .local_set(FLAGS);
}
