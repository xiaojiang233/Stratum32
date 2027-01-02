//! Direct-mapped translations into private scratch. Profiles remember only
//! the guest ranges, never data, permissions or pointers, between calls.
use super::Memory;
use crate::memory::{EXEC, PAGE, READ, RW};

// Scratch header, in u32s. Words 0..11 are Cpu::snapshot.
pub(super) const DIRTY: usize = 11;
pub(super) const MISS: usize = 12;
pub(super) const ACCESSES: usize = 13;
pub(super) const LINKS: usize = 14;
pub(super) const RETRY_OP: usize = 15;
pub(super) const FP_STATUS: usize = 16;
pub(super) const FP_VALID: usize = 17;
pub(super) const FP_BASE: usize = 18; // eight f64s, aligned to 8
pub(super) const FP_OPS: usize = FP_BASE + 16;
pub(super) const DEMAND_BYTES: usize = FP_OPS + 1;
pub(super) const TABLE: usize = DEMAND_BYTES + 1;
pub(super) const SLOTS: usize = 256;
pub(super) const ENTRY: usize = 4; // guest base, length | access, data offset, touched/dirty
pub(super) const HEADER: usize = TABLE + SLOTS * ENTRY;
pub(super) const SCRATCH_PAGES: u32 = 2;
pub(super) const INVALID: u32 = u32::MAX;
pub(super) const LINE: u32 = 64;
// Reserve space for every sparse slot first, then bound promotion and
// copying even when a loop streams over a large dense allocation.
pub(super) const TILE: u32 = 512;
const WIDE_LIMIT: usize =
    (SCRATCH_PAGES as usize * 65536 - HEADER * 4 - SLOTS * LINE as usize) / PAGE as usize;
const _: () = assert!(ENTRY == 4 && SLOTS.is_power_of_two() && WIDE_LIMIT > 0);

struct Span {
    start: u32,
    size: u32,
    idle: u8,
}

impl Span {
    fn entry(&self) -> usize {
        TABLE + (self.start / PAGE) as usize % SLOTS * ENTRY
    }
}

#[derive(Default)]
pub(super) struct Pages {
    spans: Vec<Span>,
    wide: usize, // charge each promoted entry as a full page, even a tile
    last_dense: Option<u32>,
    direction: i32,
    window: usize,
}

impl Pages {
    // A single sparse line per page works well for page-stride loops but
    // scanning records within a page quickly promotes it. After two adjacent
    // dense pages, move a bounded window ahead instead of staging the entire
    // old working set twice per new page. The prediction grants no access.
    pub fn observe(&mut self, line: u32) -> bool {
        if line == INVALID {
            return true;
        }
        let new = Span {
            start: line,
            size: LINE,
            idle: 0,
        };
        let page = line & !(PAGE - 1);
        let stalled = self.wide == WIDE_LIMIT;
        if let Some(index) = self.spans.iter().position(|s| s.entry() == new.entry()) {
            let old = &self.spans[index];
            if old.start / PAGE != line / PAGE {
                self.wide -= usize::from(old.size > LINE);
                self.spans[index] = new;
                return true;
            }
            if old.size == PAGE {
                return true;
            }
            // Center a small working set in a tile even if the first two
            // lines happen to fall on opposite sides of a tile boundary.
            // Only skip tiles for adjacent dense pages: a dense array says
            // nothing about the size of an unrelated stack frame.
            let lo = old.start.min(line);
            let hi = old.start.max(line);
            let tile = self.last_dense.is_none_or(|p| p.abs_diff(page) != PAGE)
                && old.size == LINE
                && old.start != line
                && hi - lo <= TILE - LINE;
            self.wide -= usize::from(old.size > LINE);
            self.spans.remove(index);
            if tile {
                // Stay within this guest page, including the first and last
                // pages of the 32-bit address space. Keep whole cache lines.
                let margin = (TILE - LINE - (hi - lo)) / 2;
                let start =
                    lo.saturating_sub(margin).clamp(page, page + (PAGE - TILE)) & !(LINE - 1);
                self.promote(start, TILE);
                return stalled;
            }
            self.direction = match self.last_dense {
                Some(p) if page == p.wrapping_add(PAGE) => PAGE as i32,
                Some(p) if page == p.wrapping_sub(PAGE) => -(PAGE as i32),
                _ => 0,
            };
            self.window = 2;
            self.promote(page, PAGE);
        } else if self.direction != 0
            && self
                .last_dense
                .is_some_and(|p| p.wrapping_add_signed(self.direction) == page)
        {
            // Once a linear scan outgrows scratch, discard the completed
            // window together. Don't evict unrelated sparse translations.
            if self.wide == WIDE_LIMIT && self.spans.len() == self.wide {
                self.spans.clear();
                self.wide = 0;
            }
            self.window = (self.window * 2).min(WIDE_LIMIT);
            let count = self
                .window
                .min((WIDE_LIMIT - self.wide).max(WIDE_LIMIT / 2));
            for k in 0..count {
                let Some(addr) = page.checked_add_signed(self.direction * k as i32) else {
                    break;
                };
                let candidate = Span {
                    start: addr,
                    size: PAGE,
                    idle: 0,
                };
                if self.spans.iter().any(|s| s.entry() == candidate.entry()) {
                    break;
                }
                self.promote(addr, PAGE);
            }
        } else {
            self.spans.push(new);
        }
        stalled
    }

    fn promote(&mut self, start: u32, size: u32) {
        if self.wide == WIDE_LIMIT {
            let oldest = self.spans.iter().position(|s| s.size > LINE).unwrap();
            self.spans.remove(oldest);
        } else {
            self.wide += 1;
        }
        self.spans.push(Span {
            start,
            size,
            idle: 0,
        });
        if size == PAGE {
            self.last_dense = Some(start);
        }
    }

    // A multi-loop region can visit many pages over its lifetime while
    // touching only a handful per call. Retire stale wide spans after
    // several substantial, miss-free runs. No guest data survives a call.
    pub fn age(&mut self, header: &[u32; HEADER]) {
        if self.wide <= 2 || header[MISS] != INVALID {
            return;
        }
        self.spans.retain_mut(|span| {
            if span.size == LINE {
                return true;
            }
            if header[span.entry() + 3] != 0 {
                span.idle = 0;
            } else {
                span.idle += 1;
            }
            if span.idle >= 8 {
                self.wide -= 1;
                return false;
            }
            true
        });
    }

    // For an entirely contiguous RW, non-executable range the JS bridge
    // can copy between that checked slice and private scratch directly.
    // Generated code still never sees Rust memory. No guest access can
    // interleave with the call, so writing back unchanged bytes is safe.
    pub fn contiguous(&self, mem: &Memory, header: &mut [u32; HEADER]) -> Option<(u32, usize)> {
        if self.wide == 0 || self.wide != self.spans.len() {
            return None;
        }
        let mut first = u32::MAX;
        let mut last = 0;
        for span in &self.spans {
            if span.size != PAGE || mem.page_flags(span.start)? & (RW | EXEC) != RW {
                return None;
            }
            first = first.min(span.start);
            last = last.max(span.start);
        }
        // Distinct pages (one per slot) exactly cover the interval.
        if last - first != (self.wide as u32 - 1) * PAGE {
            return None;
        }
        for span in &self.spans {
            let idx = span.entry();
            header[idx] = span.start;
            header[idx + 1] = PAGE | u32::from(RW);
            header[idx + 2] = span.start - first;
        }
        Some((first, self.wide * PAGE as usize))
    }

    pub fn stage(&self, mem: &Memory, header: &mut [u32; HEADER], data: &mut Vec<u8>) {
        data.clear();
        for span in &self.spans {
            let flags = mem.page_flags(span.start).unwrap_or(0);
            if flags & READ == 0 {
                continue;
            }
            // A single checked span never includes bytes from another page.
            // Even writable code always takes the code_gen-aware slow path.
            let access = if flags & (RW | EXEC) == RW { RW } else { READ };
            if let Ok(bytes) = mem.bytes(span.start, span.size as usize) {
                let idx = span.entry();
                header[idx] = span.start;
                header[idx + 1] = span.size | u32::from(access);
                header[idx + 2] = data.len() as u32;
                data.extend_from_slice(bytes);
            }
        }
    }

    pub fn commit_demand(
        mem: &mut Memory,
        data: &[u8],
        header: &[u32; HEADER],
    ) -> crate::Result<()> {
        let count = header[DIRTY] as usize;
        if count > data.len() / PAGE as usize {
            return Err("invalid JIT dirty count".into());
        }
        let mut offset = 0;
        for pair in header[TABLE..].chunks_exact(2).take(count) {
            let (base, size) = (pair[0], pair[1]);
            if !matches!(size, TILE | PAGE)
                || base & (size - 1) != 0
                || !mem.page_flags(base).is_some_and(|f| f & (RW | EXEC) == RW)
            {
                return Err("invalid JIT dirty range".into());
            }
            offset += size as usize;
        }
        if offset > data.len() {
            return Err("invalid JIT dirty size".into());
        }
        let mut offset = 0;
        for pair in header[TABLE..].chunks_exact(2).take(count) {
            let end = offset + pair[1] as usize;
            mem.write(pair[0], &data[offset..end])?;
            offset = end;
        }
        Ok(())
    }

    pub fn commit(
        &self,
        mem: &mut Memory,
        data: &[u8],
        header: &[u32; HEADER],
    ) -> crate::Result<()> {
        // No guest code, thunks or other threads can run between stage and commit.
        if header[DIRTY] != 0 {
            for span in &self.spans {
                let idx = span.entry();
                if header[idx + 3] & 1 != 0 {
                    let offset = header[idx + 2] as usize;
                    mem.write(span.start, &data[offset..][..span.size as usize])?;
                }
            }
        }
        Ok(())
    }
}
