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

// First fit over allocated ranges. Freed gaps naturally coalesce.
pub(crate) struct Arena {
    start: u32,
    end: u32,
    blocks: BTreeMap<u32, u32>,
    reservations: BTreeMap<u32, u32>, // allocation base -> initial protection
}
impl Arena {
    pub fn new(start: u32, end: u32) -> Self {
        Self {
            start,
            end,
            blocks: BTreeMap::new(),
            reservations: BTreeMap::new(),
        }
    }

    fn reserve(&mut self, at: u32, size: u32, unit: u32) -> Option<u32> {
        let size = align(size.max(1), unit).ok()?;
        let mut ptr = if at == 0 { self.start } else { at };
        if ptr < self.start || !ptr.is_multiple_of(unit) {
            return None;
        }
        for (&base, &len) in &self.blocks {
            if ptr.checked_add(size)? <= base {
                break;
            }
            if base + len > ptr {
                if at != 0 {
                    return None;
                }
                ptr = base + len;
            }
        }
        if ptr.checked_add(size)? > self.end {
            return None;
        }
        self.blocks.insert(ptr, size);
        Some(ptr)
    }

    pub fn alloc(&mut self, mem: &mut Memory, size: u32, zero: bool) -> Result<u32> {
        let Some(ptr) = self.reserve(0, size, 8) else {
            return Ok(0);
        };
        if zero {
            mem.bytes_mut(ptr, size as usize)?.fill(0);
        }
        Ok(ptr)
    }
    pub fn free(&mut self, ptr: u32) -> bool {
        self.blocks.remove(&ptr).is_some()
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
            0x8000 if size == 0 => self.blocks.remove(&ptr),
            0x4000 if size == 0 => self.blocks.get(&ptr).copied(),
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
            self.reservations.remove(&ptr);
        }
        Ok(true)
    }
}
