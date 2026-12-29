//! Opt-in Wasm tier. Compiled regions use isolated, checked page copies.
//! Return the retired prefix before retrying a potentially faulting instruction.
mod emit;
mod pages;

use super::{BlockInterpreter, Cpu, CpuBackend, Kind, Memory, Result};
use crate::cpu::Interpreter;
use pages::*;
use std::{cell::Cell, rc::Rc, sync::Arc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/cpu/block/jit/engine.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = compileBlock)]
    fn compile(bytes: &[u8]) -> std::result::Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = runBlock)]
    fn run(
        block: &JsValue,
        header: &mut [u32],
        pages: &mut [u8],
        budget: u32,
    ) -> std::result::Result<u32, JsValue>;
}

const HOT: u8 = 32;
const MAX_COMPILED: usize = 512;
const SHORT_RUN: u32 = 128;
const MISS_LIMIT: u8 = 8;
const RETRY_AFTER: u32 = 16_384;

#[derive(Clone, Copy, Default)]
pub struct JitStats {
    pub compiled: u64,
    pub retired: u64,
    pub failures: u64,
    pub memory_ops: u64,
    pub links: u64,
}

struct Profile {
    len: u32,
    self_loop: bool,
    short_misses: u8,
    cooldown: u32,
    hits: u8,
    code: Option<JsValue>,
    pages: Pages,
}

impl Profile {
    fn observe_run(&mut self, page: u32, retired: u32) {
        self.pages.observe(page);
        // Rapid page churn can cost more in copies and host transitions
        // than interpreting the same micro-ops. Retry after a bounded pause.
        if page != INVALID && retired < SHORT_RUN {
            self.short_misses += 1;
            if self.short_misses == MISS_LIMIT {
                self.cooldown = RETRY_AFTER;
                self.short_misses = 0;
            }
        } else {
            self.short_misses = 0;
        }
    }
}

#[derive(Default)]
pub struct WasmJit {
    decoder: BlockInterpreter,
    // Indexed by BlockInterpreter block ID. Discard together on any reset.
    profiles: Vec<Profile>,
    space: Option<Arc<()>>,
    limit: u32,
    compiled: usize,
    disabled: bool,
    stats: Rc<Cell<JitStats>>,
    data: Vec<u8>,
}

impl WasmJit {
    pub fn counters(&self) -> Rc<Cell<JitStats>> {
        self.stats.clone()
    }

    fn clear_profiles(&mut self) {
        self.profiles.clear();
        self.compiled = 0;
    }
}

impl CpuBackend for WasmJit {
    fn step(&mut self, cpu: &mut Cpu, mem: &mut Memory) -> Result<()> {
        Interpreter.step(cpu, mem)
    }

    fn run_blocks(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut Memory,
        budget: u32,
        limit: u32,
    ) -> Result<u32> {
        let ip = cpu.eip;
        if budget == 0 || ip >= limit {
            return Ok(0);
        }
        if self.limit != limit
            || self.decoder.code_gen != mem.code_gen()
            || !self
                .space
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, &mem.identity))
        {
            self.decoder.reset_cache(mem.code_gen());
            self.clear_profiles();
            self.limit = limit;
            self.space = Some(mem.identity.clone());
        }

        let (id, reset) = self.decoder.get_or_compile(mem, ip, limit)?;
        if reset {
            self.clear_profiles();
        }
        let block = &self.decoder.blocks[id];
        if id == self.profiles.len() {
            let ops = emit::prefix(block);
            self.profiles.push(Profile {
                len: ops.len() as u32,
                self_loop: ops
                    .last()
                    .is_some_and(|op| matches!(op.k, Kind::JmpRel | Kind::JccRel) && op.disp == ip),
                short_misses: 0,
                cooldown: 0,
                hits: 0,
                code: None,
                pages: Pages::default(),
            });
        }
        let p = &mut self.profiles[id];
        if p.len != 0 && budget >= p.len && !self.disabled && p.cooldown == 0 {
            p.hits = p.hits.saturating_add(1);
            let mut stats = self.stats.get();
            if p.hits == HOT && self.compiled < MAX_COMPILED {
                let bytes = emit::module(&self.decoder, id);
                match compile(&bytes) {
                    Ok(code) => {
                        p.code = Some(code);
                        self.compiled += 1;
                        stats.compiled += 1;
                    }
                    Err(_) => {
                        self.disabled = true;
                        stats.failures += 1;
                    }
                }
                self.stats.set(stats);
            }
            if let Some(code) = &p.code {
                let mut header = [0; HEADER];
                header[..11].copy_from_slice(&cpu.snapshot());
                header[MISS] = INVALID;
                p.pages.stage(mem, &mut header, &mut self.data);
                match run(code, &mut header, &mut self.data, budget) {
                    Ok(n) if n <= budget && (n > 0 || header[MISS] != INVALID) => {
                        if n > 0 {
                            p.pages.commit(mem, &self.data, header[DIRTY])?;
                            cpu.regs.copy_from_slice(&header[..8]);
                            cpu.eip = header[8];
                            cpu.eflags = header[9];
                            stats.retired += u64::from(n);
                            stats.memory_ops += u64::from(header[ACCESSES]);
                            stats.links += u64::from(header[LINKS]);
                            self.stats.set(stats);
                        }
                        p.observe_run(header[MISS], n);
                        if n != 0 {
                            return Ok(n);
                        }
                        // Miss at the first instruction. Fall through to a
                        // checked prefix, avoiding a zero-progress return to Machine.
                    }
                    _ => {
                        // Host trap: no staged writes or registers committed.
                        p.code = None;
                        stats.failures += 1;
                        self.stats.set(stats);
                    }
                }
            }
        }
        if p.len != 0 {
            let cap = if p.self_loop && p.cooldown != 0 {
                budget.min(p.cooldown)
            } else {
                budget.min(p.len)
            };
            let n = self.decoder.execute_blocks(cpu, mem, cap, limit, true)?;
            p.cooldown = p.cooldown.saturating_sub(n);
            if n != 0 {
                return Ok(n);
            }
        }
        // Unsupported op or first-op fault: reproduce the reference error
        // (including bytes, instruction and access type) for SEH.
        self.step(cpu, mem)?;
        Ok(1)
    }
}
