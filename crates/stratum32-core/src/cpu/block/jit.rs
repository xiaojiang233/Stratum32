//! Opt-in Wasm tier. Compiled regions use isolated, checked page copies.
//! Return the retired prefix before retrying a potentially faulting instruction.
mod emit;
mod pager;
mod pages;

use super::{BlockInterpreter, Cpu, CpuBackend, Memory, Result};
use crate::cpu::{alu::DF, Interpreter, ECX, EDI, ESI};
use pages::*;
use std::{cell::Cell, rc::Rc, sync::Arc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/cpu/block/jit/engine.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = installPager)]
    fn install_pager(
        bytes: &[u8],
        source: JsValue,
        scratch_pages: u32,
    ) -> std::result::Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = compileBlock)]
    fn compile(
        bytes: &[u8],
        scratch_pages: u32,
        pager: &JsValue,
    ) -> std::result::Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = runCopy)]
    fn run_copy(
        block: &JsValue,
        source: &[u8],
        destination: &mut [u8],
        count: u32,
    ) -> std::result::Result<(), JsValue>;

    #[wasm_bindgen(catch, js_name = runDemand)]
    fn run_demand(
        block: &JsValue,
        header: &mut [u32],
        output: &mut [u8],
        guest: &[u8],
        flags: &[u8],
        budget: u32,
    ) -> std::result::Result<u32, JsValue>;

    #[wasm_bindgen(catch, js_name = runBlock)]
    fn run(
        block: &JsValue,
        header: &mut [u32],
        pages: &mut [u8],
        budget: u32,
    ) -> std::result::Result<u32, JsValue>;
}

// Small programs warm up in 32 visits. For larger working sets, count
// the useful prefix at loop headers and stop tiering up call targets.
const WARMUP: u16 = 60 * 1024;
const LARGE_WORKING_SET: usize = 1024;
const CODE_PRESSURE: usize = 1 << 20;
pub(super) const COPY_MIN: u32 = 64;
const MAX_COMPILED: usize = 2048;
// Conservative cost model in guest instructions. Two copies for checked
// contiguous data, four for gathered data. Slice tails don't count as churn.
const SHORT_RUN: u32 = 128;
const BYTES_PER_OP: u32 = 96;
const SHORT_LIMIT: u8 = 8;
const RETRY_AFTER: u32 = 16_384;

#[derive(Clone, Copy, Default)]
pub struct JitStats {
    pub compiled: u64,
    pub retired: u64,
    pub failures: u64,
    pub memory_ops: u64,
    pub links: u64,
    pub calls: u64,
    pub misses: u64,
    pub staged: u64,
    pub cooldowns: u64,
    pub x87_ops: u64,
}

// Most decoded blocks never become hot. Keep their counters compact and
// allocate translation history only when entering generated code.
#[derive(Default)]
struct Entry {
    heat: u16,
    len: Option<u8>,
    hot: Option<Box<Profile>>,
}

struct Profile {
    short_exits: u8,
    cooldown: u32,
    retry: u32,
    code: Option<JsValue>,
    x87: bool,
    frontier: usize,
    refreshes: u8,
    demand: bool,
    pages: Pages,
}

impl Entry {
    fn ready(&mut self, block: &super::Block, budget: u32, pressure: bool) -> bool {
        let len = *self
            .len
            .get_or_insert_with(|| emit::prefix(block).len() as u8);
        if len == 0 || budget < u32::from(len) {
            return false;
        }
        if let Some(p) = self.hot.as_mut() {
            if p.cooldown != 0 {
                p.cooldown = p.cooldown.saturating_sub(u32::from(len));
                return false;
            }
            return true;
        }
        let work = if pressure {
            u16::from(len.max(8))
        } else {
            WARMUP / 32
        };
        self.heat = (self.heat + work).min(WARMUP);
        self.heat == WARMUP
    }
}

impl Profile {
    fn observe_run(
        &mut self,
        line: u32,
        retired: u32,
        budget: u32,
        bytes: usize,
        pressure: bool,
        stats: &mut JitStats,
    ) {
        // Rapid page churn can cost more in copies and host transitions
        // than interpreting the same micro-ops. Retry after a bounded pause.
        let stalled = self.demand || self.pages.observe(line);
        // A sparse scan can refill the same partial window on each call.
        // Keep the low threshold for single-page crossing operands and
        // retain dense scans staging at most one line per instruction.
        const MULTI_PAGE: usize = 8 * 1024;
        // In a large address space we compete with already-linked decoded
        // blocks. Demand calls must cover both the host crossing and copies.
        let minimum = if pressure {
            1024 + bytes as u32 / 32
        } else if !self.demand {
            SHORT_RUN + bytes as u32 / BYTES_PER_OP
        } else if bytes < MULTI_PAGE {
            64 + bytes as u32 / 768
        } else {
            (2 * SHORT_RUN + bytes as u32 / BYTES_PER_OP).min(bytes as u32 / LINE)
        };
        if !self.demand && line != INVALID && bytes >= MULTI_PAGE && retired < minimum {
            self.demand = true;
            self.short_exits = 0;
            return;
        }
        if stalled
            && retired < minimum
            && budget >= SHORT_RUN
            && budget - retired >= super::MAX_BLOCK_OPS as u32
        {
            self.short_exits += 1;
            if self.short_exits >= if pressure { 4 } else { SHORT_LIMIT } {
                stats.cooldowns += 1;
                self.cooldown = self.retry;
                self.retry = (self.retry * 4).min(16 * RETRY_AFTER);
                self.short_exits = 0;
            }
        } else if retired >= minimum {
            self.short_exits = self.short_exits.saturating_sub(1);
            if self.short_exits == 0 {
                self.retry = RETRY_AFTER;
            }
        }
    }
}

// Short, branch-heavy code can spend more time profiling than executing
// generated code. Periodically sample again so a later hot phase still tiers up.
const SAMPLE: u32 = 256 * 1024;
#[derive(Default)]
struct Sampling {
    interpreted: u32,
    compiled: u32,
    pause: u32,
}

impl Sampling {
    fn record(&mut self, n: u32) {
        self.interpreted = self.interpreted.saturating_add(n);
        if self.interpreted >= SAMPLE {
            if self.compiled < SAMPLE / 64 {
                self.pause = SAMPLE;
            }
            self.interpreted = 0;
            self.compiled = 0;
        }
    }
}

#[derive(Default)]
pub struct WasmJit {
    decoder: BlockInterpreter,
    sampling: Sampling,
    // Indexed by BlockInterpreter block ID. Discard together on any reset.
    profiles: Vec<Entry>,
    space: Option<Arc<()>>,
    limit: u32,
    compiled: usize,
    generated_bytes: usize,
    disabled: bool,
    stats: Rc<Cell<JitStats>>,
    data: Vec<u8>,
    demand_data: Vec<u8>,
    copies: [Option<JsValue>; 3],
}

impl WasmJit {
    pub fn counters(&self) -> Rc<Cell<JitStats>> {
        self.stats.clone()
    }

    // The three width-specialized kernels have no embedded guest addresses.
    // Each REP iteration still costs a guest step, including at a slice cut.
    fn copy(&mut self, cpu: &mut Cpu, mem: &mut Memory, budget: u32, id: usize) -> Option<u32> {
        let block = &self.decoder.blocks[id];
        let op = &block.ops[0];
        if !matches!(op.k, super::Kind::RepMovs) || cpu.eflags & DF != 0 {
            return None;
        }
        let width = op.w();
        let n = cpu.regs[ECX].min(budget).min(65536 / width as u32);
        if n < COPY_MIN {
            return None;
        }
        let bytes = n as usize * width;
        let (src, dst) = mem.jit_copy_slices(cpu.regs[ESI], cpu.regs[EDI], bytes)?;
        let kernel = &mut self.copies[width.trailing_zeros() as usize];
        let mut stats = self.stats.get();
        if kernel.is_none() {
            *kernel = compile(
                &emit::copy_module(width),
                SCRATCH_PAGES,
                &JsValue::UNDEFINED,
            )
            .ok();
            stats.compiled += u64::from(kernel.is_some());
        }
        if !kernel
            .as_ref()
            .is_some_and(|code| run_copy(code, src, dst, n).is_ok())
        {
            self.disabled = true;
            stats.failures += 1;
            self.stats.set(stats);
            return None;
        }
        cpu.regs[ESI] = cpu.regs[ESI].wrapping_add(bytes as u32);
        cpu.regs[EDI] = cpu.regs[EDI].wrapping_add(bytes as u32);
        cpu.regs[ECX] -= n;
        if cpu.regs[ECX] == 0 {
            cpu.eip = block.ips[1];
        }
        self.sampling.compiled = self.sampling.compiled.saturating_add(n);
        stats.retired += u64::from(n);
        stats.memory_ops += u64::from(n);
        stats.calls += 1;
        stats.staged += bytes as u64;
        self.stats.set(stats);
        Some(n)
    }

    fn clear_profiles(&mut self) {
        self.profiles.clear();
        self.sampling = Sampling::default();
        self.compiled = 0;
        self.generated_bytes = 0;
    }
}

fn stage_x87(cpu: &Cpu, header: &mut [u32; HEADER]) {
    header[FP_STATUS] = u32::from(cpu.fpu.status);
    header[FP_VALID] = u32::from(cpu.fpu.valid);
    for (i, value) in cpu.fpu.slots.iter().enumerate() {
        let bits = value.to_bits();
        header[FP_BASE + 2 * i] = bits as u32;
        header[FP_BASE + 2 * i + 1] = (bits >> 32) as u32;
    }
}

fn commit_x87(cpu: &mut Cpu, header: &[u32; HEADER]) {
    cpu.fpu.status = header[FP_STATUS] as u16;
    cpu.fpu.valid = header[FP_VALID] as u8;
    for (i, value) in cpu.fpu.slots.iter_mut().enumerate() {
        let lo = u64::from(header[FP_BASE + 2 * i]);
        let hi = u64::from(header[FP_BASE + 2 * i + 1]);
        *value = f64::from_bits(lo | (hi << 32));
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
        // A full flush also drops all generated regions and links. Use
        // another quarter of the existing table before evicting them.
        self.decoder.block_limit = super::TABLE_LEN * 3 / 4;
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

        if self.sampling.pause != 0 || self.disabled {
            // Use exactly the BlockInterpreter hot loop while sampling is off.
            // Its ID space can wrap even without a write to executable memory.
            let epoch = self.decoder.epoch;
            let cap = if self.disabled {
                budget
            } else {
                budget.min(self.sampling.pause)
            };
            let result = self.decoder.run_blocks(cpu, mem, cap, limit);
            if epoch != self.decoder.epoch {
                self.clear_profiles();
            } else if let Ok(n) = result {
                self.sampling.pause = self.sampling.pause.saturating_sub(n);
            }
            return result;
        }
        let (id, reset) = self.decoder.get_or_compile(mem, ip, limit)?;
        if reset {
            self.clear_profiles();
        }
        let pressure =
            self.generated_bytes >= CODE_PRESSURE || self.decoder.blocks.len() >= LARGE_WORKING_SET;
        // Large working sets use Memory's checked bulk copy in the
        // linked loop. Avoid staging a second copy and crossing JS twice.
        if !pressure {
            if let Some(n) = self.copy(cpu, mem, budget, id) {
                return Ok(n);
            }
        }
        if self.profiles.len() < self.decoder.blocks.len() {
            self.profiles
                .resize_with(self.decoder.blocks.len(), Entry::default);
        }
        let entry = &mut self.profiles[id];
        if entry.heat == WARMUP
            && entry.len.is_some_and(|n| n != 0 && budget >= u32::from(n))
            && entry.hot.as_ref().is_none_or(|p| p.cooldown == 0)
        {
            let p = entry.hot.get_or_insert_with(|| {
                Box::new(Profile {
                    short_exits: 0,
                    cooldown: 0,
                    retry: RETRY_AFTER,
                    code: None,
                    x87: false,
                    frontier: 0,
                    refreshes: 0,
                    demand: false,
                    pages: Pages::default(),
                })
            });
            let mut stats = self.stats.get();
            if p.code.is_none() {
                let module = (self.compiled < MAX_COMPILED)
                    .then(|| emit::module(&self.decoder, id, pressure))
                    .flatten();
                if let Some((bytes, x87)) = module {
                    // One trusted pager per host instance. Engines without
                    // multiple memories keep the checked JS refill path.
                    thread_local! {
                        static PAGER: JsValue = install_pager(&pager::module(), wasm_bindgen::memory(), SCRATCH_PAGES)
                            .unwrap_or(JsValue::UNDEFINED);
                    }
                    match PAGER.with(|pager| compile(&bytes, SCRATCH_PAGES, pager)) {
                        Ok(code) => {
                            // Start with a checked, empty translation table for
                            // large working sets. Avoid one exit per new line.
                            p.demand |= pressure;
                            p.code = Some(code);
                            p.x87 = x87;
                            p.frontier = self.decoder.blocks.len();
                            self.compiled += 1;
                            self.generated_bytes += bytes.len();
                            stats.compiled += 1;
                        }
                        Err(_) => {
                            self.disabled = true;
                            stats.failures += 1;
                        }
                    }
                    self.stats.set(stats);
                } else {
                    entry.len = Some(0);
                }
            }
            if let Some(code) = &p.code {
                let mut header = [0; HEADER];
                header[..11].copy_from_slice(&cpu.snapshot());
                header[MISS] = INVALID;
                if p.x87 {
                    stage_x87(cpu, &mut header);
                }
                let (result, bytes, direct) = if p.demand {
                    self.demand_data
                        .resize(SCRATCH_PAGES as usize * 65536 - HEADER * 4, 0);
                    let (guest, flags) = mem.jit_read_views();
                    let result = run_demand(
                        code,
                        &mut header,
                        &mut self.demand_data,
                        guest,
                        flags,
                        budget,
                    );
                    (result, header[DEMAND_BYTES] as usize, false)
                } else if let Some((start, len)) = p.pages.contiguous(mem, &mut header) {
                    (
                        run(code, &mut header, mem.bytes_mut(start, len)?, budget),
                        len,
                        true,
                    )
                } else {
                    p.pages.stage(mem, &mut header, &mut self.data);
                    (
                        run(code, &mut header, &mut self.data, budget),
                        self.data.len(),
                        false,
                    )
                };
                match result {
                    Ok(n)
                        if n <= budget
                            && (n > 0 || header[MISS] != INVALID || header[RETRY_OP] != 0) =>
                    {
                        if n > 0 {
                            if p.demand {
                                Pages::commit_demand(mem, &self.demand_data, &header)?;
                            } else if !direct {
                                p.pages.commit(mem, &self.data, &header)?;
                            }
                            if !p.demand && n >= 512 {
                                p.pages.age(&header);
                            }
                            cpu.regs.copy_from_slice(&header[..8]);
                            cpu.eip = header[8];
                            cpu.eflags = header[9];
                            if p.x87 {
                                commit_x87(cpu, &header);
                                stats.x87_ops += u64::from(header[FP_OPS]);
                            }
                            self.sampling.compiled = self.sampling.compiled.saturating_add(n);
                            stats.retired += u64::from(n);
                            stats.memory_ops += u64::from(header[ACCESSES]);
                            stats.links += u64::from(header[LINKS]);
                        }
                        stats.calls += 1;
                        stats.staged += bytes as u64;
                        stats.misses += u64::from(header[MISS] != INVALID);
                        p.observe_run(
                            header[MISS],
                            n,
                            budget,
                            if direct { bytes / 2 } else { bytes },
                            pressure,
                            &mut stats,
                        );
                        // A cold side of a loop may have been undecoded at
                        // compile time. Allow bounded rebuilds when that path
                        // starts causing repeated exits. Never fetch ahead.
                        if p.refreshes < 3
                            && p.short_exits >= 2
                            && header[MISS] == INVALID
                            && header[RETRY_OP] == 0
                            && self.compiled < MAX_COMPILED
                            && self.decoder.lookup(cpu.eip).is_some_and(|id| {
                                id >= p.frontier
                                    && !emit::prefix(&self.decoder.blocks[id]).is_empty()
                            })
                        {
                            p.refreshes += 1;
                            p.code = None;
                            p.short_exits = 0;
                        }
                        self.stats.set(stats);
                        if n != 0 {
                            return Ok(n);
                        }
                        // Miss at the first instruction. Fall through to a
                        // checked prefix, avoiding a zero-progress return to Machine.
                    }
                    _ => {
                        // Host trap: no staged writes or registers committed.
                        p.code = None;
                        entry.len = Some(0);
                        stats.failures += 1;
                        self.stats.set(stats);
                    }
                }
            }
        }
        let n = self.decoder.execute_blocks(
            cpu,
            mem,
            budget,
            limit,
            Some((id, !pressure)),
            Some(|next: usize, left: u32, block: &super::Block| {
                if next >= self.profiles.len() {
                    self.profiles.resize_with(next + 1, Entry::default);
                }
                self.profiles[next].ready(block, left, pressure)
            }),
        )?;
        self.sampling.record(n.max(1));
        if n != 0 {
            return Ok(n);
        }
        // Unsupported op or first-op fault: reproduce the reference error
        // (including bytes, instruction and access type) for SEH.
        self.step(cpu, mem)?;
        Ok(1)
    }
}
