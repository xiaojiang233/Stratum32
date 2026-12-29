//! Opt-in Wasm tier. Compiled regions use isolated, checked page copies.
//! Return the retired prefix before retrying a potentially faulting instruction.
mod emit;
mod pages;

use super::{BlockInterpreter, Cpu, CpuBackend, Memory, Result};
use crate::cpu::Interpreter;
use pages::*;
use std::{cell::Cell, rc::Rc, sync::Arc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/cpu/block/jit/engine.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = compileBlock)]
    fn compile(bytes: &[u8], scratch_pages: u32) -> std::result::Result<JsValue, JsValue>;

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
const SHORT_LIMIT: u8 = 8;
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
    short_exits: u8,
    cooldown: u32,
    hits: u8,
    code: Option<JsValue>,
    pages: Pages,
}

impl Profile {
    // Called for both initial dispatch and already-linked successors. No
    // JS call or full dispatcher round trip until the region is actually hot.
    fn ready(&mut self, budget: u32) -> bool {
        if self.len == 0 || budget < self.len {
            return false;
        }
        if self.cooldown != 0 {
            self.cooldown = self.cooldown.saturating_sub(self.len);
            return false;
        }
        if self.hits < HOT - 1 {
            self.hits += 1;
            return false;
        }
        self.hits == HOT - 1 || self.code.is_some()
    }

    fn observe_run(&mut self, line: u32, retired: u32, budget: u32) {
        // Rapid page churn can cost more in copies and host transitions
        // than interpreting the same micro-ops. Retry after a bounded pause.
        let stalled = self.pages.observe(line) || line == INVALID;
        if stalled && retired < SHORT_RUN && budget >= SHORT_RUN {
            self.short_exits += 1;
            if self.short_exits == SHORT_LIMIT {
                self.cooldown = RETRY_AFTER;
                self.short_exits = 0;
            }
        } else {
            self.short_exits = 0;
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
                short_exits: 0,
                cooldown: 0,
                hits: 0,
                code: None,
                pages: Pages::default(),
            });
        }
        let p = &mut self.profiles[id];
        if !self.disabled && p.ready(budget) {
            let mut stats = self.stats.get();
            if p.hits < HOT {
                p.hits = HOT;
                let module = (self.compiled < MAX_COMPILED)
                    .then(|| emit::module(&self.decoder, id))
                    .flatten();
                if let Some(bytes) = module {
                    match compile(&bytes, SCRATCH_PAGES) {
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
                } else {
                    p.len = 0;
                }
            }
            if let Some(code) = &p.code {
                let mut header = [0; HEADER];
                header[..11].copy_from_slice(&cpu.snapshot());
                header[MISS] = INVALID;
                p.pages.stage(mem, &mut header, &mut self.data);
                match run(code, &mut header, &mut self.data, budget) {
                    Ok(n) if n <= budget && (n > 0 || header[MISS] != INVALID) => {
                        if n > 0 {
                            p.pages.commit(mem, &self.data, &header)?;
                            cpu.regs.copy_from_slice(&header[..8]);
                            cpu.eip = header[8];
                            cpu.eflags = header[9];
                            stats.retired += u64::from(n);
                            stats.memory_ops += u64::from(header[ACCESSES]);
                            stats.links += u64::from(header[LINKS]);
                            self.stats.set(stats);
                        }
                        p.observe_run(header[MISS], n, budget);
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
        let n = self
            .decoder
            .execute_blocks::<true>(cpu, mem, budget, limit, |next, left| {
                !self.disabled && self.profiles[next].ready(left)
            })?;
        if n != 0 {
            return Ok(n);
        }
        // Unsupported op or first-op fault: reproduce the reference error
        // (including bytes, instruction and access type) for SEH.
        self.step(cpu, mem)?;
        Ok(1)
    }
}
