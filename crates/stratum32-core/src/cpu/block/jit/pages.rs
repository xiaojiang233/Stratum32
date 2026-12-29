//! Direct-mapped translations into private scratch. Profiles remember only
//! the guest ranges, never data, permissions or pointers, between calls.
use super::Memory;
use crate::memory::{EXEC, PAGE, READ, RW};

// Scratch header, in u32s. Words 0..11 are Cpu::snapshot.
pub(super) const DIRTY: usize = 11;
pub(super) const MISS: usize = 12;
pub(super) const ACCESSES: usize = 13;
pub(super) const LINKS: usize = 14;
pub(super) const TABLE: usize = 16;
pub(super) const SLOTS: usize = 256;
pub(super) const ENTRY: usize = 4; // guest base, length | access, data offset, dirty
pub(super) const HEADER: usize = TABLE + SLOTS * ENTRY;
pub(super) const SCRATCH_PAGES: u32 = 2;
pub(super) const INVALID: u32 = u32::MAX;
pub(super) const LINE: u32 = 64;
// Reserve space for every sparse slot first, then bound promotion and
// copying even when a loop streams over a large dense allocation.
const FULL_LIMIT: usize =
    (SCRATCH_PAGES as usize * 65536 - HEADER * 4 - SLOTS * LINE as usize) / PAGE as usize;
const _: () = assert!(ENTRY == 4 && SLOTS.is_power_of_two() && FULL_LIMIT > 0);

struct Span {
    start: u32,
    size: u32,
}

impl Span {
    fn entry(&self) -> usize {
        TABLE + (self.start / PAGE) as usize % SLOTS * ENTRY
    }
}

#[derive(Default)]
pub(super) struct Pages {
    spans: Vec<Span>,
}

impl Pages {
    // Return true on conflict or unserviceable miss. New slots and line
    // promotions are progress, not a reason to put the region on cooldown.
    pub fn observe(&mut self, line: u32) -> bool {
        if line == INVALID {
            return false;
        }
        let new = Span {
            start: line,
            size: LINE,
        };
        let Some(index) = self.spans.iter().position(|s| s.entry() == new.entry()) else {
            self.spans.push(new);
            return false;
        };
        let old = &self.spans[index];
        if old.start / PAGE != line / PAGE {
            self.spans[index] = new;
            return true;
        }
        if old.size == PAGE {
            return true;
        }
        // Keep exactly one copy per page, including for a single operand
        // straddling two lines. Promotions are in FIFO order.
        self.spans.remove(index);
        if self.spans.iter().filter(|s| s.size == PAGE).count() == FULL_LIMIT {
            let oldest = self.spans.iter().position(|s| s.size == PAGE).unwrap();
            self.spans.remove(oldest);
        }
        self.spans.push(Span {
            start: line & !(PAGE - 1),
            size: PAGE,
        });
        false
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
                if header[idx + 3] != 0 {
                    let offset = header[idx + 2] as usize;
                    mem.write(span.start, &data[offset..][..span.size as usize])?;
                }
            }
        }
        Ok(())
    }
}
