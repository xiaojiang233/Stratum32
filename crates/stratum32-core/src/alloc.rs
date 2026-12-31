use crate::memory::{align, Memory, EXEC, PAGE, READ, RW};
use crate::Result;
use std::collections::BTreeMap;

// Metadata bit outside the R/W/X mask. A committed PAGE_NOACCESS page
// must remain distinguishable from a reserved/unmapped page (flags == 0)
// even when re-protecting a PE image, stack, or heap outside this arena.
pub(crate) const NO_ACCESS: u8 = 8;

pub(crate) fn page_access(protection: u32) -> Option<u8> {
    Some(match protection {
        1 => NO_ACCESS,
        2 => READ,
        4 => RW,
        0x10 => EXEC,
        0x20 => READ | EXEC,
        0x40 => RW | EXEC,
        _ => return None,
    })
}

// Address-ordered first fit. Scanning every live allocation on each HeapAlloc
// makes loading large object graphs quadratic even on an unfragmented heap.
pub(crate) struct Arena {
    start: u32,
    end: u32,
    blocks: BTreeMap<u32, u32>,
    gaps: BTreeMap<u32, u32>, // free intervals [start, end), always coalesced
    reservations: BTreeMap<u32, u32>, // allocation base -> initial protection
}
impl Arena {
    pub fn new(start: u32, end: u32) -> Self {
        Self {
            start,
            end,
            blocks: BTreeMap::new(),
            gaps: BTreeMap::from([(start, end)]),
            reservations: BTreeMap::new(),
        }
    }

    fn reserve(&mut self, at: u32, size: u32, unit: u32) -> Option<u32> {
        let size = align(size.max(1), unit).ok()?;
        let (&lo, &hi) = if at == 0 {
            self.gaps
                .iter()
                .find(|&(&a, &b)| b - a >= size && align(a, unit).is_ok_and(|p| p <= b - size))?
        } else {
            self.gaps.range(..=at).next_back()?
        };
        let ptr = if at == 0 { align(lo, unit).ok()? } else { at };
        let end = ptr.checked_add(size)?;
        if !ptr.is_multiple_of(unit) || end > hi {
            return None;
        }
        self.gaps.remove(&lo);
        if lo < ptr {
            self.gaps.insert(lo, ptr);
        }
        if end < hi {
            self.gaps.insert(end, hi);
        }
        self.blocks.insert(ptr, size);
        Some(ptr)
    }

    fn release_range(&mut self, lo: u32, hi: u32) {
        let end = self.gaps.remove(&hi).unwrap_or(hi);
        if let Some((_, prev_end)) = self.gaps.range_mut(..lo).next_back() {
            if *prev_end == lo {
                *prev_end = end;
                return;
            }
        }
        self.gaps.insert(lo, end);
    }

    pub fn alloc(&mut self, mem: &mut Memory, size: u32, zero: bool) -> Result<u32> {
        self.alloc_aligned(mem, size, zero, 8)
    }
    pub(crate) fn alloc_aligned(
        &mut self,
        mem: &mut Memory,
        size: u32,
        zero: bool,
        unit: u32,
    ) -> Result<u32> {
        let Some(ptr) = self.reserve(0, size, unit) else {
            return Ok(0);
        };
        if zero {
            mem.bytes_mut(ptr, size as usize)?.fill(0);
        }
        Ok(ptr)
    }
    pub fn free(&mut self, ptr: u32) -> bool {
        let Some(len) = self.blocks.remove(&ptr) else {
            return false;
        };
        self.release_range(ptr, ptr + len);
        true
    }
    pub fn size(&self, ptr: u32) -> Option<u32> {
        self.blocks.get(&ptr).copied()
    }
    pub fn realloc(
        &mut self,
        mem: &mut Memory,
        ptr: u32,
        size: u32,
        zero: bool,
        in_place: bool,
    ) -> Result<u32> {
        let Some(&old) = self.blocks.get(&ptr) else {
            return Ok(0);
        };
        let Some(new_len) = align(size.max(1), 8).ok() else {
            return Ok(0);
        };
        let limit = self
            .blocks
            .range(ptr + 1..)
            .next()
            .map_or(self.end, |(&p, _)| p);
        if new_len <= limit - ptr {
            if zero && size > old {
                mem.bytes_mut(ptr + old, (size - old) as usize)?.fill(0);
            }
            if new_len < old {
                self.release_range(ptr + new_len, ptr + old);
            } else if new_len > old {
                self.gaps.remove(&(ptr + old));
                if ptr + new_len < limit {
                    self.gaps.insert(ptr + new_len, limit);
                }
            }
            self.blocks.insert(ptr, new_len);
            return Ok(ptr);
        }
        if in_place {
            return Ok(0);
        }
        let new = self.alloc(mem, size, zero)?;
        if new != 0 {
            let bytes = mem.bytes(ptr, old as usize)?.to_vec();
            mem.write(new, &bytes)?;
            self.free(ptr);
        }
        Ok(new)
    }

    pub(crate) fn available(&self) -> u32 {
        self.end - self.start - self.blocks.values().sum::<u32>()
    }

    fn contains(&self, ptr: u32, len: u32) -> bool {
        self.blocks
            .range(..=ptr)
            .next_back()
            .is_some_and(|(&start, &size)| {
                ptr.checked_add(len).is_some_and(|end| end <= start + size)
            })
    }

    /// Base address and initial protection of a private virtual allocation.
    pub fn reservation(&self, addr: u32) -> Option<(u32, u32)> {
        let (&base, &size) = self.blocks.range(..=addr).next_back()?;
        if addr - base >= size {
            return None;
        }
        Some((base, *self.reservations.get(&base)?))
    }

    pub fn virtual_alloc(
        &mut self,
        mem: &mut Memory,
        at: u32,
        size: u32,
        flags: u32,
        protect: u32,
    ) -> Result<u32> {
        let Some(access) = page_access(protect) else {
            return Ok(0);
        };
        if size == 0 || flags & 0x3000 == 0 {
            return Ok(0);
        }
        let addr = at & !(PAGE - 1);
        let Some(len) = size
            .checked_add(at - addr)
            .and_then(|n| align(n, PAGE).ok())
        else {
            return Ok(0);
        };
        let ptr = if flags & 0x2000 != 0 || at == 0 {
            let Some(ptr) = self.reserve(addr, len, PAGE) else {
                return Ok(0);
            };
            self.reservations.insert(ptr, protect);
            ptr
        } else if self.contains(addr, len) {
            addr
        } else {
            return Ok(0);
        };
        if flags & 0x1000 != 0 {
            mem.protect(ptr, len, access)?;
        }
        Ok(ptr)
    }

    pub fn virtual_free(
        &mut self,
        mem: &mut Memory,
        ptr: u32,
        size: u32,
        flags: u32,
    ) -> Result<bool> {
        let len = match flags {
            0x8000 | 0x4000 if size == 0 => self.blocks.get(&ptr).copied(),
            0x4000 if ptr.is_multiple_of(PAGE) => align(size, PAGE)
                .ok()
                .filter(|&len| self.contains(ptr, len)),
            _ => None,
        };
        let Some(len) = len else { return Ok(false) };
        mem.protect(ptr, len, RW)?;
        mem.bytes_mut(ptr, len as usize)?.fill(0);
        mem.protect(ptr, len, 0)?;
        if flags == 0x8000 {
            self.free(ptr);
            self.reservations.remove(&ptr);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_blocks_skip_short_gaps_and_release_padding() {
        let mut mem = Memory::new(2 * PAGE as usize).unwrap();
        mem.protect(PAGE, PAGE, RW).unwrap();
        let mut heap = Arena::new(PAGE, PAGE + 64);
        let a = heap.alloc(&mut mem, 8, false).unwrap();
        let b = heap.alloc(&mut mem, 16, false).unwrap();
        let c = heap.alloc(&mut mem, 16, false).unwrap();
        assert!(heap.free(b));
        // The first gap has 16 bytes, but only 8 after alignment.
        let vb = heap.alloc_aligned(&mut mem, 16, true, 16).unwrap();
        assert_eq!(vb, PAGE + 48);
        let d = heap.alloc(&mut mem, 16, false).unwrap();
        assert_eq!(d, b);
        let padding = heap.alloc(&mut mem, 8, false).unwrap();
        assert_eq!(padding, PAGE + 40);
        for ptr in [vb, c, d, padding, a] {
            assert!(heap.free(ptr));
        }
        assert_eq!(heap.alloc(&mut mem, 64, true).unwrap(), PAGE);
    }

    #[test]
    fn gaps_preserve_first_fit_after_shrink_growth_move_and_release() {
        let mut mem = Memory::new(8 * PAGE as usize).unwrap();
        mem.protect(PAGE, PAGE, RW).unwrap();
        let mut heap = Arena::new(PAGE, 2 * PAGE);
        let a = heap.alloc(&mut mem, 32, true).unwrap();
        let b = heap.alloc(&mut mem, 16, true).unwrap();
        let c = heap.alloc(&mut mem, 8, true).unwrap();
        assert!(heap.free(b));
        assert!(!heap.free(b));
        assert_eq!(heap.realloc(&mut mem, a, 8, false, true).unwrap(), a);
        assert_eq!(heap.realloc(&mut mem, a, 40, true, true).unwrap(), a);
        assert_eq!(heap.realloc(&mut mem, a, 49, true, true).unwrap(), 0);
        assert_eq!(heap.alloc(&mut mem, 7, false).unwrap(), a + 40);
        mem.write_u32(a, 1234).unwrap();
        let d = heap.realloc(&mut mem, a, 49, true, false).unwrap();
        assert_eq!(d, c + 8);
        assert_eq!(mem.read_u32(d).unwrap(), 1234);
        assert_eq!(heap.alloc(&mut mem, 40, false).unwrap(), a);
        for ptr in [a, c, d, a + 40] {
            assert!(heap.free(ptr));
        }
        assert_eq!(heap.alloc(&mut mem, PAGE, false).unwrap(), PAGE);
        assert_eq!(heap.alloc(&mut mem, 1, false).unwrap(), 0);

        let mut vm = Arena::new(2 * PAGE, 8 * PAGE);
        let mid = 4 * PAGE;
        assert_eq!(
            vm.virtual_alloc(&mut mem, mid, PAGE, 0x3000, 4).unwrap(),
            mid
        );
        assert_eq!(
            vm.virtual_alloc(&mut mem, mid - PAGE, 2 * PAGE, 0x3000, 4)
                .unwrap(),
            0
        );
        assert!(vm.virtual_free(&mut mem, mid, 0, 0x4000).unwrap());
        assert_eq!(
            vm.virtual_alloc(&mut mem, 0, 3 * PAGE, 0x3000, 4).unwrap(),
            5 * PAGE
        );
        assert!(vm.virtual_free(&mut mem, mid, 0, 0x8000).unwrap());
        assert!(vm.virtual_free(&mut mem, 5 * PAGE, 0, 0x8000).unwrap());
        assert_eq!(
            vm.virtual_alloc(&mut mem, 0, 6 * PAGE, 0x3000, 4).unwrap(),
            2 * PAGE
        );
    }
}
