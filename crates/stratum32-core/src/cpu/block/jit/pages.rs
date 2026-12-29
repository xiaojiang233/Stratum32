//! The compiled module only sees private copies. A trace remembers page
//! numbers, never pointers, permissions or contents, between invocations.
use super::Memory;
use crate::memory::{EXEC, PAGE, READ, RW};

pub(super) const SLOTS: usize = 4;
// Scratch header, in u32s. Words 0..11 are Cpu::snapshot.
pub(super) const DIRTY: usize = 11;
pub(super) const MISS: usize = 12;
pub(super) const ACCESSES: usize = 13;
pub(super) const LINKS: usize = 14;
pub(super) const READ_TAG: usize = 15;
pub(super) const WRITE_TAG: usize = READ_TAG + SLOTS;
pub(super) const HEADER: usize = WRITE_TAG + SLOTS;
pub(super) const INVALID: u32 = u32::MAX;
const SIZE: usize = PAGE as usize;

#[derive(Default)]
pub(super) struct Pages {
    // Most recently missed first. One slot per guest page, even with aliases.
    numbers: Vec<u32>,
}

impl Pages {
    pub fn observe(&mut self, page: u32) {
        if page == INVALID || self.numbers.contains(&page) {
            return;
        }
        self.numbers.truncate(SLOTS - 1);
        self.numbers.insert(0, page);
    }

    pub fn stage(&self, mem: &Memory, header: &mut [u32; HEADER], data: &mut Vec<u8>) {
        header[READ_TAG..].fill(INVALID);
        data.resize(self.numbers.len() * SIZE, 0);
        for (slot, &page) in self.numbers.iter().enumerate() {
            let addr = page * PAGE;
            let flags = mem.page_flags(addr).unwrap_or(0);
            if flags & READ == 0 {
                continue;
            }
            // A valid tag implies an entire resident readable page. Stores
            // to code always side-exit, even if the page is writable.
            if let Ok(bytes) = mem.bytes(addr, SIZE) {
                data[slot * SIZE..][..SIZE].copy_from_slice(bytes);
                header[READ_TAG + slot] = page;
                if flags & (RW | EXEC) == RW {
                    header[WRITE_TAG + slot] = page;
                }
            }
        }
    }

    pub fn commit(&self, mem: &mut Memory, data: &[u8], mask: u32) -> crate::Result<()> {
        // No guest code, thunks or other threads can run between stage and commit.
        for (slot, &page) in self.numbers.iter().enumerate() {
            if mask & (1 << slot) != 0 {
                mem.write(page * PAGE, &data[slot * SIZE..][..SIZE])?;
            }
        }
        Ok(())
    }
}
