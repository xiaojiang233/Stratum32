//! A bounded region of previously decoded basic blocks. Compiled code sees
//! only the register header and validated page copies in private scratch.
mod memory;
mod region;
mod x87;

use super::super::{Block, BlockInterpreter, Kind, Op, ESP};
use super::pages;
use crate::cpu::alu::{mask, AF, CF, DF, OF, PF, SF, ZF};
use wasm_encoder::{
    BlockType::Empty, CodeSection, ExportKind, ExportSection, Function, FunctionSection,
    ImportSection, InstructionSink, MemArg, MemoryType, Module, TypeSection, ValType::I32,
};

// Parameter zero is the slice budget. Header word n maps to local n+1.
const BUDGET: u32 = 0;
const GPR: u32 = 1;
const SP: u32 = GPR + ESP as u32;
const IP: u32 = 9;
const FLAGS: u32 = 10;
const FS: u32 = 11;
const DIRTY: u32 = 1 + pages::DIRTY as u32;
const MISS: u32 = 1 + pages::MISS as u32;
const ACCESSES: u32 = 1 + pages::ACCESSES as u32;
const LINKS: u32 = 1 + pages::LINKS as u32;
const LHS: u32 = LINKS + 1;
const RHS: u32 = LHS + 1;
const RES: u32 = RHS + 1;
const RAN: u32 = RES + 1;
const ADDR: u32 = RAN + 1;
const SLOT: u32 = ADDR + 1;

fn slot(local: u32) -> MemArg {
    MemArg {
        offset: ((local - GPR) * 4).into(),
        align: 2,
        memory_index: 0,
    }
}

fn access(op: &Op) -> bool {
    use Kind::*;
    matches!(
        op.k,
        MovRM
            | MovMR
            | MovMI
            | Lods
            | Xlat
            | Stos
            | MovsxRM
            | MovzxRM
            | AluRM
            | AluMR
            | AluMI
            | IncM
            | DecM
            | PushR
            | PushI
            | PopR
            | FldM32
            | FldM64
            | FildM32
            | FildM64
            | FstM32
            | FstpM32
            | FstpM64
            | FopM32
            | FcomM32
            | FcomM64
    )
}

pub(super) fn prefix(block: &Block) -> &[Op] {
    use Kind::*;
    let n = block
        .ops
        .iter()
        .take_while(|op| {
            matches!(
                op.k,
                Nop | JmpRel
                    | JccRel
                    | CountBranch
                    | Carry
                    | Lea
                    | MovRR
                    | MovRI
                    | MovRM
                    | MovMR
                    | MovMI
                    | Lods
                    | Xlat
                    | Stos
                    | MovzxRM
                    | MovsxRM
                    | MovsxRR
                    | MovzxRR
                    | PushR
                    | PushI
                    | PopR
                    | AluRR
                    | AluRI
                    | AluRM
                    | AluMR
                    | AluMI
                    | IncR
                    | DecR
                    | IncM
                    | DecM
                    | NotR
            ) || x87::supports(op)
        })
        .count();
    &block.ops[..n]
}

fn truncate(i: &mut InstructionSink, width: usize) {
    if width < 4 {
        i.i32_const(mask(width) as i32).i32_and();
    }
}

fn write_reg(i: &mut InstructionSink, dst: u32, width: usize) {
    if width != 4 {
        let mask = mask(width) as i32;
        i.i32_const(mask)
            .i32_and()
            .local_get(dst)
            .i32_const(!mask)
            .i32_and()
            .i32_or();
    }
    i.local_set(dst);
}

fn alu(f: &mut Function, op: &Op, reg: u32) {
    use Kind::*;
    let width = op.w();
    let sign_bit = (width * 8 - 1) as i32;
    let inc_dec = matches!(op.k, IncR | DecR | IncM | DecM);
    let sub = match op.k {
        IncR | IncM => 0,
        DecR | DecM => 1,
        _ => op.sub(),
    };
    let logic = sub >= 3;
    let mem_dst = matches!(op.k, AluMR | AluMI | IncM | DecM);
    let mut i = f.instructions();
    if mem_dst {
        memory::load(&mut i, width, false);
    } else {
        i.local_get(reg);
        truncate(&mut i, width);
    }
    i.local_tee(LHS);
    match op.k {
        AluRR => {
            i.local_get(GPR + u32::from(op.b));
        }
        AluRI | AluMI => {
            i.i32_const(op.imm as i32);
        }
        AluMR => {
            i.local_get(reg);
        }
        AluRM => memory::load(&mut i, width, false),
        _ => {
            i.i32_const(1);
        }
    }
    truncate(&mut i, width);
    i.local_tee(RHS);
    match sub {
        0 => i.i32_add(),
        1 | 2 => i.i32_sub(),
        3 | 6 => i.i32_and(),
        4 => i.i32_or(),
        5 => i.i32_xor(),
        _ => unreachable!(),
    };
    truncate(&mut i, width);
    i.local_set(RES);
    if !matches!(sub, 2 | 6) {
        if mem_dst {
            i.local_get(ADDR).local_get(RES);
            memory::store(&mut i, width);
        } else {
            i.local_get(RES);
            write_reg(&mut i, reg, width);
        }
    }
    // Match Cpu::alu, including preserved CF on INC/DEC and AF on logic.
    let clear = OF | SF | ZF | PF | if inc_dec { 0 } else { CF } | if logic { 0 } else { AF };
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
            .i32_const(sign_bit)
            .i32_shr_u()
            .i32_const(11)
            .i32_shl()
            .i32_or();
    }
    i.local_get(RES)
        .i32_const(sign_bit)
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

fn instruction(f: &mut Function, op: &Op, previous: Option<&Op>, ip: u32, retired: u32, exit: u32) {
    use Kind::*;
    let reg = GPR + u32::from(op.r);
    let mut i = f.instructions();
    if x87::supports(op) {
        x87::check(&mut i, op, ip, retired, exit);
    }
    if access(op) {
        // An adjacent MOV store changes no addressing registers and its
        // write guard implies READ for the entire operand. Reuse its checked
        // scratch offset only for the same address and width in this block.
        let reuse = matches!(op.k, MovRM | MovzxRM | MovsxRM | AluRM)
            && previous.is_some_and(|prev| {
                matches!(prev.k, MovMR | MovMI)
                    && prev.b == op.b
                    && prev.disp == op.disp
                    && prev.s & 7 == op.s & 7
                    && prev.w() == op.w()
            });
        if !reuse {
            memory::guard(&mut i, op, ip, retired, exit);
        }
        if !matches!(op.k, PushR | PushI | PopR) {
            i.local_get(ACCESSES)
                .i32_const(1)
                .i32_add()
                .local_set(ACCESSES);
        }
    }
    match op.k {
        Nop | JmpRel | JccRel | CountBranch => {}
        Carry => {
            i.local_get(FLAGS)
                .i32_const(!CF as i32)
                .i32_and()
                .i32_const(op.imm as i32)
                .i32_or()
                .local_set(FLAGS);
        }
        MovRR | MovRI => {
            if matches!(op.k, MovRR) {
                i.local_get(GPR + u32::from(op.b));
            } else {
                i.i32_const(op.imm as i32);
            }
            write_reg(&mut i, reg, op.w());
        }
        MovzxRR | MovsxRR => {
            i.local_get(GPR + u32::from(op.b));
            if matches!(op.k, MovzxRR) {
                truncate(&mut i, op.w());
            } else if op.w() == 1 {
                i.i32_extend8_s();
            } else {
                i.i32_extend16_s();
            }
            i.local_set(reg);
        }
        Lods | Stos => {
            if matches!(op.k, Lods) {
                memory::load(&mut i, op.w(), false);
                write_reg(&mut i, reg, op.w());
            } else {
                i.local_get(ADDR).local_get(reg);
                memory::store(&mut i, op.w());
            }
            let ptr = GPR + u32::from(op.b & 15);
            i.local_get(ptr)
                .i32_const(-(op.w() as i32))
                .i32_const(op.w() as i32)
                .local_get(FLAGS)
                .i32_const(DF as i32)
                .i32_and()
                .select()
                .i32_add()
                .local_set(ptr);
        }
        Xlat | MovRM | MovzxRM | MovsxRM => {
            memory::load(&mut i, op.w(), matches!(op.k, MovsxRM));
            write_reg(
                &mut i,
                reg,
                if matches!(op.k, MovRM | Xlat) {
                    op.w()
                } else {
                    4
                },
            );
        }
        MovMR | MovMI | PushR | PushI => {
            i.local_get(ADDR);
            if matches!(op.k, MovMI | PushI) {
                i.i32_const(op.imm as i32);
            } else {
                i.local_get(reg);
            }
            if matches!(op.k, PushR | PushI) {
                memory::store(&mut i, 4);
                i.local_get(SP).i32_const(4).i32_sub().local_set(SP);
            } else {
                memory::store(&mut i, op.w());
            }
        }
        PopR => {
            memory::load(&mut i, 4, false);
            i.local_get(SP)
                .i32_const(4)
                .i32_add()
                .local_set(SP)
                .local_set(reg);
        }
        Lea => {
            memory::address(&mut i, op);
            i.local_set(reg);
        }
        NotR => {
            i.local_get(reg)
                .i32_const(mask(op.w()) as i32)
                .i32_xor()
                .local_set(reg);
        }
        AluRR | AluRI | AluRM | AluMR | AluMI | IncR | DecR | IncM | DecM => alu(f, op, reg),
        _ if x87::supports(op) => x87::emit(&mut i, op),
        _ => unreachable!(),
    }
}

fn side_exit(i: &mut InstructionSink, ip: u32, retired: u32, exit: u32) {
    i.i32_const(ip as i32)
        .local_set(IP)
        .local_get(RAN)
        .i32_const(retired as i32)
        .i32_add()
        .local_set(RAN)
        .br(exit + 1);
}

pub(super) fn module(decoder: &BlockInterpreter, root: usize) -> Option<(Vec<u8>, bool)> {
    let mut f = Function::new([(x87::LAST_I32, I32), (2, wasm_encoder::ValType::F64)]);
    for r in GPR..=LINKS {
        f.instructions().i32_const(0).i32_load(slot(r)).local_set(r);
    }
    let x87 = region::emit(&mut f, decoder, root)?;
    let mut i = f.instructions();
    for r in GPR..=LINKS {
        i.i32_const(0).local_get(r).i32_store(slot(r));
    }
    i.local_get(RAN).end();
    let mut types = TypeSection::new();
    types.ty().function([I32], [I32]);
    let mut imports = ImportSection::new();
    imports.import(
        "env",
        "scratch",
        MemoryType {
            minimum: pages::SCRATCH_PAGES.into(),
            maximum: Some(pages::SCRATCH_PAGES.into()),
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
    Some((module.finish(), x87))
}
