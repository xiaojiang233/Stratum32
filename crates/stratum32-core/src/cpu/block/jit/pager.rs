//! A fixed host function for checked scratch refills. This module has no
//! guest-dependent code and no callbacks. Only the host invokes begin/end.
//! The translated regions import refill and scratch, never the Rust memory.
//! Only load8_u (PTE) and memory.copy *from* memory 1 may read the host.
use super::pages::{DEMAND_BYTES, ENTRY, HEADER, SCRATCH_PAGES, SLOTS, TABLE, TILE};
use crate::memory::{EXEC, PAGE, READ, RW};
use wasm_encoder::{
    BlockType::Empty, CodeSection, ConstExpr, ExportKind, ExportSection, Function, FunctionSection,
    GlobalSection, GlobalType, ImportSection, InstructionSink, MemArg, MemoryType, Module,
    TypeSection, ValType::I32,
};

const DATA: i32 = (HEADER * 4) as i32;
const CAPACITY: i32 = (SCRATCH_PAGES as i32 * 65536 - DATA) / PAGE as i32;
// Record the 30 occupied header indices in unused tail space for writeback.
const LIST: i32 = SCRATCH_PAGES as i32 * 65536 - 32 * 4;
const _: () = assert!(CAPACITY <= 32 && DATA + CAPACITY * PAGE as i32 <= LIST);

// Private globals. BOUND is zero outside a synchronous demand transaction.
const BASE: u32 = 0;
const PTE: u32 = 1;
const BOUND: u32 = 2;
const USED: u32 = 3;
// Last page staged in full, or -2 when the transaction is empty.
const DENSE: u32 = 4;

pub(super) fn module() -> Vec<u8> {
    let mut types = TypeSection::new();
    types.ty().function([I32; 3], []);
    types.ty().function([], [I32]);
    types.ty().function([I32; 3], [I32]);
    let mut imports = ImportSection::new();
    let memory = MemoryType {
        minimum: 0,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    };
    imports.import(
        "env",
        "scratch",
        MemoryType {
            minimum: SCRATCH_PAGES.into(),
            maximum: Some(SCRATCH_PAGES.into()),
            ..memory
        },
    );
    imports.import("env", "source", memory);
    let mut globals = GlobalSection::new();
    for _ in 0..=DENSE {
        globals.global(
            GlobalType {
                val_type: I32,
                mutable: true,
                shared: false,
            },
            &ConstExpr::i32_const(0),
        );
    }
    let mut functions = FunctionSection::new();
    let mut exports = ExportSection::new();
    for (id, name) in [(0, "begin"), (1, "end"), (2, "refill")] {
        functions.function(id);
        exports.export(name, ExportKind::Func, id);
    }
    let mut begin = Function::new([]);
    begin
        .instructions()
        .local_get(0)
        .global_set(BASE)
        .local_get(1)
        .global_set(PTE)
        .local_get(2)
        .global_set(BOUND)
        .i32_const(0)
        .global_set(USED)
        .i32_const(-2)
        .global_set(DENSE)
        .end();
    let mut end = Function::new([]);
    end.instructions()
        .i32_const(0)
        .global_set(BOUND)
        .global_get(USED)
        .end();
    let mut code = CodeSection::new();
    code.function(&begin).function(&end).function(&refill());
    let mut module = Module::new();
    module
        .section(&types)
        .section(&imports)
        .section(&functions)
        .section(&globals)
        .section(&exports)
        .section(&code);
    module.finish()
}

fn word(index: usize) -> MemArg {
    MemArg {
        offset: (index * 4) as u64,
        align: 2,
        memory_index: 0,
    }
}

fn reject(i: &mut InstructionSink) {
    i.if_(Empty).i32_const(0).return_().end();
}

fn refill() -> Function {
    const ADDR: u32 = 0;
    const WIDTH: u32 = 1;
    const WRITE: u32 = 2;
    const TAG: u32 = 3;
    const ACCESS: u32 = 4;
    const SLOT: u32 = 5;
    const START: u32 = 6;
    const SIZE: u32 = 7;
    const OFFSET: u32 = 8;
    const IN_PAGE: u32 = 9;
    const COPIED: u32 = 10;
    let mut f = Function::new([(8, I32)]);
    let mut i = f.instructions();

    // Bound the entire guest operand before looking up its PTE. Width is
    // a generated constant, but check it here too to avoid wrapping sums.
    i.local_get(ADDR)
        .i32_const(12)
        .i32_shr_u()
        .local_tee(TAG)
        .global_get(BOUND)
        .i32_ge_u()
        .local_get(WIDTH)
        .i32_const(1)
        .i32_sub()
        .i32_const(7)
        .i32_gt_u()
        .i32_or()
        .local_get(ADDR)
        .i32_const(PAGE as i32 - 1)
        .i32_and()
        .local_get(WIDTH)
        .i32_add()
        .i32_const(PAGE as i32)
        .i32_gt_u()
        .i32_or();
    reject(&mut i);
    i.global_get(PTE)
        .local_get(TAG)
        .i32_add()
        .i32_load8_u(MemArg {
            offset: 0,
            align: 0,
            memory_index: 1,
        })
        .local_tee(ACCESS)
        .i32_const(READ as i32)
        .i32_and()
        .i32_eqz();
    reject(&mut i);
    i.i32_const(RW as i32)
        .i32_const(READ as i32)
        .local_get(ACCESS)
        .i32_const((RW | EXEC) as i32)
        .i32_and()
        .i32_const(RW as i32)
        .i32_eq()
        .select()
        .local_tee(ACCESS)
        .i32_const(RW as i32)
        .i32_ne()
        .local_get(WRITE)
        .i32_eqz()
        .i32_eqz()
        .i32_and();
    reject(&mut i);
    i.local_get(TAG)
        .i32_const(SLOTS as i32 - 1)
        .i32_and()
        .i32_const((ENTRY * 4) as i32)
        .i32_mul()
        .i32_const((TABLE * 4) as i32)
        .i32_add()
        .local_tee(SLOT)
        .i32_load(word(1))
        .if_(Empty);
    // Only widen a tile on the *same* page. Copy its prefix and suffix
    // independently so prior stores in this transaction stay visible.
    i.local_get(SLOT)
        .i32_load(word(0))
        .local_tee(START)
        .i32_const(12)
        .i32_shr_u()
        .local_get(TAG)
        .i32_ne()
        .local_get(SLOT)
        .i32_load(word(1))
        .i32_const(-4)
        .i32_and()
        .i32_const(TILE as i32)
        .i32_ne()
        .i32_or()
        .local_get(START)
        .i32_const(TILE as i32 - 1)
        .i32_and()
        .i32_or();
    reject(&mut i);
    i.local_get(START)
        .i32_const(PAGE as i32 - 1)
        .i32_and()
        .local_set(IN_PAGE)
        .local_get(SLOT)
        .i32_load(word(2))
        .local_get(IN_PAGE)
        .i32_sub()
        .local_set(OFFSET)
        .local_get(TAG)
        .i32_const(12)
        .i32_shl()
        .local_set(START)
        .i32_const(DATA)
        .local_get(OFFSET)
        .i32_add()
        .global_get(BASE)
        .local_get(START)
        .i32_add()
        .local_get(IN_PAGE)
        .memory_copy(0, 1)
        .local_get(IN_PAGE)
        .i32_const(TILE as i32)
        .i32_add()
        .local_set(IN_PAGE)
        .i32_const(DATA)
        .local_get(OFFSET)
        .i32_add()
        .local_get(IN_PAGE)
        .i32_add()
        .global_get(BASE)
        .local_get(START)
        .i32_add()
        .local_get(IN_PAGE)
        .i32_add()
        .i32_const(PAGE as i32)
        .local_get(IN_PAGE)
        .i32_sub()
        .memory_copy(0, 1)
        .i32_const(PAGE as i32)
        .local_set(SIZE)
        .i32_const((PAGE - TILE) as i32)
        .local_set(COPIED);
    i.else_();
    i.global_get(USED).i32_const(CAPACITY).i32_ge_u();
    reject(&mut i);
    i.i32_const(PAGE as i32)
        .i32_const(TILE as i32)
        .local_get(ADDR)
        .i32_const(TILE as i32 - 1)
        .i32_and()
        .local_get(WIDTH)
        .i32_add()
        .i32_const(TILE as i32)
        .i32_gt_u()
        // A dense scan can coexist with unrelated sparse reads. Only
        // predict a whole page for a direct neighbour in either direction.
        .local_get(TAG)
        .global_get(DENSE)
        .i32_sub()
        .i32_const(1)
        .i32_add()
        .i32_const(2)
        .i32_le_u()
        .i32_or()
        .select()
        .local_tee(SIZE)
        .local_set(COPIED)
        .i32_const(0)
        .local_get(SIZE)
        .i32_sub()
        .local_get(ADDR)
        .i32_and()
        .local_set(START)
        .global_get(USED)
        .i32_const(12)
        .i32_shl()
        .local_get(START)
        .i32_const(PAGE as i32 - 1)
        .i32_and()
        .i32_add()
        .local_set(OFFSET)
        .i32_const(DATA)
        .local_get(OFFSET)
        .i32_add()
        .global_get(BASE)
        .local_get(START)
        .i32_add()
        .local_get(SIZE)
        .memory_copy(0, 1)
        .global_get(USED)
        .i32_const(2)
        .i32_shl()
        .local_get(SLOT)
        .i32_const(2)
        .i32_shr_u()
        .i32_store(word(LIST as usize / 4))
        .global_get(USED)
        .i32_const(1)
        .i32_add()
        .global_set(USED);
    i.end();
    i.local_get(SIZE)
        .i32_const(PAGE as i32)
        .i32_eq()
        .if_(Empty)
        .local_get(TAG)
        .global_set(DENSE)
        .end();
    i.local_get(SLOT)
        .local_get(START)
        .i32_store(word(0))
        .local_get(SLOT)
        .local_get(SIZE)
        .local_get(ACCESS)
        .i32_or()
        .i32_store(word(1))
        .local_get(SLOT)
        .local_get(OFFSET)
        .i32_store(word(2))
        .i32_const(0)
        .i32_const(0)
        .i32_load(word(DEMAND_BYTES))
        .local_get(COPIED)
        .i32_add()
        .i32_store(word(DEMAND_BYTES))
        .i32_const(1)
        .end();
    f
}
