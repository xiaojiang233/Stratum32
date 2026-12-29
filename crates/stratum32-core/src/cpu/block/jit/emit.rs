//! One function per hot prefix: run(budget) -> retired instructions.
//! Snapshot words 0..10 followed by staged stack writes. Only constant offsets
//! in a separate scratch memory are used, never addresses from guest registers.
use super::super::{Kind, Op, ESP};
use crate::cpu::alu::{AF, CF, OF, PF, SF, ZF};
use wasm_encoder::{
    BlockType, CodeSection, ExportKind, ExportSection, Function, FunctionSection, ImportSection,
    Instruction::*, MemArg, MemoryType, Module, TypeSection, ValType::I32,
};

// Wasm locals: parameter 0, snapshot words 1..=10, then temporaries.
const BUDGET: u32 = 0;
const GPR: u32 = 1;
const IP: u32 = 9;
const FLAGS: u32 = 10;
const LHS: u32 = 11;
const RHS: u32 = 12;
const RES: u32 = 13;
const RAN: u32 = 14;

fn slot(local: u32) -> MemArg {
    MemArg {
        offset: ((local - GPR) * 4).into(),
        align: 2,
        memory_index: 0,
    }
}

pub(super) const STACK_WORDS: usize = 16;

// Only include balanced pushes/pops. Every read is then satisfied by an
// earlier push, and every iteration touches exactly the same stack range.
// Never admit an unrelated write to ESP in a prefix using that range.
pub(super) fn prefix(ops: &[Op]) -> (u32, usize) {
    use Kind::*;
    let (mut depth, mut peak) = (0, 0);
    let mut changed_sp = false;
    let mut result = (0, 0);
    for (index, op) in ops.iter().enumerate() {
        match op.k {
            PushR | PushI if !changed_sp && depth < STACK_WORDS => {
                depth += 1;
                peak = peak.max(depth);
            }
            PopR if depth != 0 && op.r as usize != ESP => depth -= 1,
            _ if supported(op) => {
                if op.r as usize == ESP && !matches!(op.k, JccRel) {
                    if peak != 0 {
                        break;
                    }
                    changed_sp = true;
                }
            }
            _ => break,
        }
        if depth == 0 {
            result = (index as u32 + 1, peak);
        }
    }
    result
}

fn supported(op: &Op) -> bool {
    use Kind::*;
    match op.k {
        Nop | JmpRel => true,
        JccRel => matches!(op.r, 4 | 5), // JE and JNE
        MovRR | MovRI | AluRR | AluRI | IncR | DecR | NotR => op.w() == 4,
        _ => false,
    }
}

fn alu(f: &mut Function, op: &Op, dst: u32) {
    use Kind::*;
    let inc_dec = matches!(op.k, IncR | DecR);
    let sub = match op.k {
        IncR => 0,
        DecR => 1,
        _ => op.sub(),
    };
    let logic = sub >= 3;
    let rhs = match op.k {
        AluRR => LocalGet(GPR + u32::from(op.b)),
        AluRI => I32Const(op.imm as i32),
        _ => I32Const(1),
    };
    let instr = match sub {
        0 => I32Add,
        1 | 2 => I32Sub,
        3 | 6 => I32And,
        4 => I32Or,
        5 => I32Xor,
        _ => unreachable!(),
    };
    f.instructions().local_get(dst).local_tee(LHS);
    f.instruction(&rhs)
        .instruction(&LocalTee(RHS))
        .instruction(&instr);
    if matches!(sub, 2 | 6) {
        // CMP, TEST
        f.instruction(&LocalSet(RES));
    } else {
        f.instructions().local_tee(RES).local_set(dst);
    }

    // Match Cpu::alu, including preserved CF on INC/DEC and AF on logic.
    let clear = OF | SF | ZF | PF | if inc_dec { 0 } else { CF } | if logic { 0 } else { AF };
    let mut i = f.instructions();
    i.local_get(FLAGS).i32_const(!clear as i32).i32_and();
    if !logic {
        if !inc_dec {
            if sub == 0 {
                i.local_get(RES).local_get(LHS);
            } else {
                i.local_get(LHS).local_get(RHS);
            }
            i.i32_lt_u().i32_or();
        }
        i.local_get(LHS)
            .local_get(RHS)
            .i32_xor()
            .local_get(RES)
            .i32_xor()
            .i32_const(AF as i32)
            .i32_and()
            .i32_or();
        i.local_get(LHS).local_get(RHS).i32_xor();
        if sub == 0 {
            i.i32_const(-1).i32_xor();
        }
        i.local_get(LHS)
            .local_get(RES)
            .i32_xor()
            .i32_and()
            .i32_const(31)
            .i32_shr_u()
            .i32_const(11)
            .i32_shl()
            .i32_or();
    }
    i.local_get(RES)
        .i32_const(31)
        .i32_shr_u()
        .i32_const(7)
        .i32_shl()
        .i32_or()
        .local_get(RES)
        .i32_eqz()
        .i32_const(6)
        .i32_shl()
        .i32_or()
        .local_get(RES)
        .i32_const(255)
        .i32_and()
        .i32_popcnt()
        .i32_const(1)
        .i32_and()
        .i32_eqz()
        .i32_const(2)
        .i32_shl()
        .i32_or()
        .local_set(FLAGS);
}

pub(super) fn module(start: u32, end: u32, ops: &[Op], words: usize) -> Vec<u8> {
    use Kind::*;
    const SP: u32 = GPR + ESP as u32;
    let mut depth = 0;
    let mut f = Function::new([(RAN + words as u32, I32)]);
    let cost = ops.len() as i32;
    for r in GPR..=FLAGS {
        f.instructions().i32_const(0).i32_load(slot(r)).local_set(r);
    }

    // The caller guarantees one complete iteration fits. Back edges to
    // the same entry can stay in Wasm while the remaining budget permits.
    let last = ops.last().unwrap();
    let repeats = matches!(last.k, JmpRel | JccRel) && last.disp == start;
    if repeats {
        f.instructions().loop_(BlockType::Empty);
    }
    for op in ops {
        let dst = GPR + u32::from(op.r);
        match op.k {
            Nop | JmpRel | JccRel => {}
            PushR | PushI => {
                depth += 1;
                let mut i = f.instructions();
                if matches!(op.k, PushR) {
                    i.local_get(dst);
                } else {
                    i.i32_const(op.imm as i32);
                }
                i.local_set(RAN + depth)
                    .local_get(SP)
                    .i32_const(4)
                    .i32_sub()
                    .local_set(SP);
            }
            PopR => {
                f.instructions()
                    .local_get(RAN + depth)
                    .local_set(dst)
                    .local_get(SP)
                    .i32_const(4)
                    .i32_add()
                    .local_set(SP);
                depth -= 1;
            }
            MovRI => {
                f.instructions().i32_const(op.imm as i32).local_set(dst);
            }
            MovRR => {
                f.instructions()
                    .local_get(GPR + u32::from(op.b))
                    .local_set(dst);
            }
            NotR => {
                f.instructions()
                    .local_get(dst)
                    .i32_const(-1)
                    .i32_xor()
                    .local_set(dst);
            }
            AluRR | AluRI | IncR | DecR => alu(&mut f, op, dst),
            _ => unreachable!(),
        }
    }
    let mut i = f.instructions();
    match last.k {
        JmpRel => {
            i.i32_const(last.disp as i32);
        }
        JccRel => {
            i.i32_const(last.disp as i32)
                .i32_const(end as i32)
                .local_get(FLAGS)
                .i32_const(ZF as i32)
                .i32_and();
            if last.r == 5 {
                i.i32_eqz();
            }
            i.select();
        }
        _ => {
            i.i32_const(end as i32);
        }
    }
    i.local_set(IP)
        .local_get(RAN)
        .i32_const(cost)
        .i32_add()
        .local_set(RAN);
    if repeats {
        i.local_get(IP)
            .i32_const(start as i32)
            .i32_eq()
            .local_get(BUDGET)
            .local_get(RAN)
            .i32_sub()
            .i32_const(cost)
            .i32_ge_u()
            .i32_and()
            .br_if(0)
            .end();
    }
    for r in GPR..=FLAGS {
        i.i32_const(0).local_get(r).i32_store(slot(r));
    }
    for d in 1..=words as u32 {
        // Store deepest first, matching ascending guest addresses.
        i.i32_const(0)
            .local_get(RAN + d)
            .i32_store(slot(FLAGS + 1 + words as u32 - d));
    }
    i.local_get(RAN).end();

    let mut types = TypeSection::new();
    types.ty().function([I32], [I32]);
    let mut imports = ImportSection::new();
    imports.import(
        "env",
        "scratch",
        MemoryType {
            minimum: 1,
            maximum: Some(1),
            memory64: false,
            shared: false,
            page_size_log2: None,
        },
    );
    let mut functions = FunctionSection::new();
    functions.function(0);
    let mut exports = ExportSection::new();
    exports.export("run", ExportKind::Func, 0);
    let mut code = CodeSection::new();
    code.function(&f);
    let mut module = Module::new();
    module
        .section(&types)
        .section(&imports)
        .section(&functions)
        .section(&exports)
        .section(&code);
    module.finish()
}
