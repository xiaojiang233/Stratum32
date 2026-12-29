//! Opt-in tier for browser Wasm. Share the exact decoder and micro-ops
//! with BlockInterpreter. Each dispatch retires a non-faulting prefix OR
//! one checked instruction, so Result::Err never loses a retired count.
mod emit;

use super::{BlockInterpreter, Cpu, CpuBackend, Memory, Result};
use crate::{
    cpu::{Interpreter, ESP},
    memory::{EXEC, PAGE, RW},
};
use std::{cell::Cell, rc::Rc, sync::Arc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/cpu/block/jit/engine.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = compileBlock)]
    fn compile(bytes: &[u8]) -> std::result::Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = runBlock)]
    fn run(
        block: &JsValue,
        registers: &mut [u32],
        budget: u32,
    ) -> std::result::Result<u32, JsValue>;
}

const HOT: u8 = 32;
const MAX_COMPILED: usize = 512;

#[derive(Clone, Copy, Default)]
pub struct JitStats {
    pub compiled: u64,
    pub retired: u64,
    pub failures: u64,
}

struct Profile {
    len: u32,
    words: usize,
    hits: u8,
    code: Option<JsValue>,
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
            let (len, words) = emit::prefix(&block.ops);
            self.profiles.push(Profile {
                len,
                words,
                hits: 0,
                code: None,
            });
        }
        let p = &mut self.profiles[id];
        // Guard every entry, including cache hits. Reject page crossings,
        // executable aliases and wrapping ESP. A failed guard is not itself
        // a guest fault: a preceding instruction might still need to retire.
        let sp = cpu.regs[ESP];
        let bottom = sp.wrapping_sub(4 * p.words as u32);
        let safe_stack = p.words == 0
            || (bottom / PAGE == sp.wrapping_sub(1) / PAGE
                && mem
                    .page_flags(bottom)
                    .is_some_and(|flags| flags & (RW | EXEC) == RW));
        if p.len == 0 || !safe_stack {
            // No linear guest loads/stores in generated code. Re-fetch and
            // execute at the exact fault IP through Memory (including FS,
            // KUSER, cross-page checks, REP iterations and code_gen writes).
            self.step(cpu, mem)?;
            return Ok(1);
        }

        if budget >= p.len && !self.disabled {
            p.hits = p.hits.saturating_add(1);
            let mut stats = self.stats.get();
            if p.hits == HOT && self.compiled < MAX_COMPILED {
                let n = p.len as usize;
                let bytes = emit::module(ip, block.ips[n], &block.ops[..n], p.words);
                match compile(&bytes) {
                    Ok(code) => {
                        p.code = Some(code);
                        self.compiled += 1;
                        stats.compiled += 1;
                    }
                    Err(_) => {
                        // CSP or unsupported engine. Avoid repeated attempts.
                        self.disabled = true;
                        stats.failures += 1;
                    }
                }
                self.stats.set(stats);
            }
            if let Some(code) = &p.code {
                let mut scratch = [0; 10 + emit::STACK_WORDS];
                let regs = &mut scratch[..10 + p.words];
                regs[..10].copy_from_slice(&cpu.snapshot()[..10]);
                if let Ok(n) = run(code, regs, budget) {
                    if n != 0 && n <= budget && n.is_multiple_of(p.len) {
                        if p.words != 0 {
                            let stack = mem.bytes_mut(bottom, 4 * p.words)?;
                            for (slot, word) in
                                stack.as_chunks_mut::<4>().0.iter_mut().zip(&regs[10..])
                            {
                                slot.copy_from_slice(&word.to_le_bytes());
                            }
                        }
                        cpu.regs.copy_from_slice(&regs[..8]);
                        cpu.eip = regs[8];
                        cpu.eflags = regs[9];
                        stats.retired += u64::from(n);
                        self.stats.set(stats);
                        return Ok(n);
                    }
                }
                // No guest writes and no CPU state committed on a host trap.
                p.code = None;
                stats.failures += 1;
                self.stats.set(stats);
            }
        }
        // Cold or partial prefix. Never cross the checked exit, even when
        // there is budget left: Machine must account for these steps first.
        self.decoder.run_blocks(cpu, mem, budget.min(p.len), limit)
    }
}
