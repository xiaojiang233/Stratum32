use crate::Result;
use std::ops::Range;

pub const PAGE: u32 = 4096;
pub const KUSER_SHARED_DATA: u32 = 0x7ffe_0000;
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const EXEC: u8 = 4;
pub const RW: u8 = READ | WRITE;

fn build_kuser_shared_data() -> Box<[u8; PAGE as usize]> {
    let mut page = Box::new([0u8; PAGE as usize]);
    let put_u32 = |buf: &mut [u8], off: usize, v: u32| {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    };
    put_u32(&mut *page, 0x004, 0x0fa0_0000); // TickCountMultiplier
    for (i, u) in r"C:\WINNT".encode_utf16().enumerate() {
        let off = 0x030 + i * 2;
        page[off..off + 2].copy_from_slice(&u.to_le_bytes());
    }
    put_u32(&mut *page, 0x260, 1); // NtProductType = NtProductWinNt
    page[0x264] = 1; // ProductTypeIsValid
    put_u32(&mut *page, 0x26c, 5); // NtMajorVersion = 5 (Win2000)
    put_u32(&mut *page, 0x270, 0); // NtMinorVersion = 0
    for pf in [3usize, 6, 10] {
        page[0x274 + pf] = 1; // MMX, SSE, SSE2
    }
    page
}

pub(crate) fn align(value: u32, unit: u32) -> Result<u32> {
    value
        .checked_add(unit - 1)
        .map(|n| n & !(unit - 1))
        .ok_or("address overflow".into())
}

pub struct Memory {
    data: Vec<u8>,
    pages: Vec<u8>,
    kuser: Box<[u8; PAGE as usize]>,
    module_headers: std::collections::BTreeMap<u32, Box<[u8; PAGE as usize]>>,
    code_gen: u64,
    // A backend may be reused with a different memory at the same generation.
    #[cfg(target_arch = "wasm32")]
    pub(crate) identity: std::sync::Arc<()>,
}

impl Memory {
    pub fn new(size: usize) -> Result<Self> {
        if size == 0 || size > 0x7000_0000 || !size.is_multiple_of(PAGE as usize) {
            return Err(
                "memory size must be page aligned and below synthetic module handles".into(),
            );
        }
        // Surface a refused wasm memory.grow as a load error while the
        // previous emulator (if any) is still alive during Reset.
        #[cfg(target_arch = "wasm32")]
        let data = {
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size).map_err(|_| {
                format!(
                    "Cannot allocate {} MiB. Choose a smaller guest memory size.",
                    size >> 20
                )
            })?;
            bytes.resize(size, 0);
            bytes
        };
        #[cfg(not(target_arch = "wasm32"))]
        let data = vec![0; size];
        Ok(Self {
            data,
            pages: vec![0; size / PAGE as usize],
            kuser: build_kuser_shared_data(),
            module_headers: Default::default(),
            code_gen: 1,
            #[cfg(target_arch = "wasm32")]
            identity: std::sync::Arc::new(()),
        })
    }

    #[inline(always)]
    pub(crate) fn code_gen(&self) -> u64 {
        self.code_gen
    }

    pub fn page_flags(&self, addr: u32) -> Option<u8> {
        let page = (addr as usize) >> 12;
        self.pages.get(page).copied()
    }

    pub fn size(&self) -> u32 {
        self.data.len() as u32
    }

    fn range(&self, addr: u32, len: usize, access: u8) -> Result<Range<usize>> {
        let start = addr as usize;
        let end = start
            .checked_add(len)
            .filter(|&end| end <= self.data.len())
            .ok_or_else(|| {
                format!(
                    "memory out of bounds at {:#010x}, length {len}, required {access:#x}",
                    addr.max(self.size())
                )
            })?;
        if start != end && access != 0 {
            let first = start >> 12;
            let last = (end - 1) >> 12;
            for (offset, flags) in self.pages[first..=last].iter().enumerate() {
                if flags & access != access {
                    let page = first + offset;
                    return Err(format!(
                        "access violation at {:#010x}, page {page:#x}, required {access:#x}",
                        addr.max((page as u32) << 12)
                    ));
                }
            }
        }
        Ok(start..end)
    }

    pub fn protect(&mut self, addr: u32, len: u32, flags: u8) -> Result<()> {
        let range = self.range(addr, len as usize, 0)?;
        if len != 0 {
            let p0 = range.start >> 12;
            let p1 = (range.end - 1) >> 12;
            if flags & EXEC != 0 || self.pages[p0..=p1].iter().any(|&p| p & EXEC != 0) {
                self.code_gen = self.code_gen.wrapping_add(1);
            }
            self.pages[p0..=p1].fill(flags);
        }
        Ok(())
    }

    // Built-in HMODULEs live outside the linear guest arena. Some CRTs read
    // the NT headers directly to check for a PE data directory. Only the
    // header page is mapped; it has no code or regular export directory.
    pub(crate) fn expose_builtin(&mut self, base: u32) {
        self.module_headers.entry(base).or_insert_with(|| {
            let mut header = Box::new([0; PAGE as usize]);
            header[..2].copy_from_slice(b"MZ");
            header[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            header[0x80..0x84].copy_from_slice(b"PE\0\0");
            header[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes()); // i386
            header[0x94..0x96].copy_from_slice(&224u16.to_le_bytes());
            header[0x96..0x98].copy_from_slice(&0x2102u16.to_le_bytes());
            let opt = &mut header[0x98..];
            opt[..2].copy_from_slice(&0x10bu16.to_le_bytes());
            opt[28..32].copy_from_slice(&base.to_le_bytes());
            opt[32..36].copy_from_slice(&PAGE.to_le_bytes());
            opt[36..40].copy_from_slice(&512u32.to_le_bytes());
            opt[40..42].copy_from_slice(&5u16.to_le_bytes());
            opt[48..50].copy_from_slice(&4u16.to_le_bytes());
            opt[56..60].copy_from_slice(&PAGE.to_le_bytes());
            opt[60..64].copy_from_slice(&PAGE.to_le_bytes());
            opt[68..70].copy_from_slice(&2u16.to_le_bytes());
            opt[92..96].copy_from_slice(&16u32.to_le_bytes());
            header
        });
    }

    pub(crate) fn is_builtin_header(&self, base: u32) -> bool {
        self.module_headers.contains_key(&base)
    }

    pub fn bytes(&self, addr: u32, len: usize) -> Result<&[u8]> {
        if addr >= 0x7000_0000 {
            let base = addr & !(PAGE - 1);
            if let Some(header) = self.module_headers.get(&base) {
                let off = (addr - base) as usize;
                if let Some(bytes) = header.get(off..off.saturating_add(len)) {
                    return Ok(bytes);
                }
                return Err(format!(
                    "access violation at {:#010x}, required {READ:#x}",
                    base + PAGE
                ));
            }
        }
        if addr >= KUSER_SHARED_DATA {
            if let Some(off) = addr.checked_sub(KUSER_SHARED_DATA).map(|o| o as usize) {
                if let Some(end) = off.checked_add(len).filter(|&e| e <= PAGE as usize) {
                    return Ok(&self.kuser[off..end]);
                }
            }
        }
        Ok(&self.data[self.range(addr, len, READ)?])
    }

    pub(crate) fn check_write(&self, addr: u32, len: usize) -> Result<()> {
        self.range(addr, len, WRITE).map(|_| ())
    }

    pub fn bytes_mut(&mut self, addr: u32, len: usize) -> Result<&mut [u8]> {
        let range = self.range(addr, len, WRITE)?;
        if range.start != range.end
            && self.pages[range.start >> 12..=(range.end - 1) >> 12]
                .iter()
                .any(|&p| p & EXEC != 0)
        {
            self.code_gen = self.code_gen.wrapping_add(1);
        }
        Ok(&mut self.data[range])
    }

    pub fn write(&mut self, addr: u32, bytes: &[u8]) -> Result<()> {
        self.bytes_mut(addr, bytes.len())?.copy_from_slice(bytes);
        Ok(())
    }

    /// Bulk forward REP MOVS copy when ranges do not clobber overlap.
    pub(crate) fn rep_movs(&mut self, src: u32, dst: u32, bytes: usize) -> Result<bool> {
        let Some(src_end) = src.checked_add(bytes as u32) else {
            return Ok(false);
        };
        let Some(dst_end) = dst.checked_add(bytes as u32) else {
            return Ok(false);
        };
        if dst > src && dst < src_end {
            return Ok(false);
        }
        if src_end as usize > self.data.len() || dst_end as usize > self.data.len() {
            return Ok(false);
        }
        let s = self.range(src, bytes, READ)?;
        let d = self.range(dst, bytes, WRITE)?;
        if bytes != 0
            && self.pages[d.start >> 12..=(d.end - 1) >> 12]
                .iter()
                .any(|&p| p & EXEC != 0)
        {
            self.code_gen = self.code_gen.wrapping_add(1);
        }
        self.data.copy_within(s, d.start);
        Ok(true)
    }

    // Synchronous host refill uses read-only views. Generated Wasm has
    // no access to either view and stores only into private scratch.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn jit_read_views(&self) -> (&[u8], &[u8]) {
        (&self.data, &self.pages)
    }

    // Private Wasm scratch receives only the exact readable source. The
    // destination is disjoint, writable and cannot invalidate executable code.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn jit_copy_slices(
        &mut self,
        src: u32,
        dst: u32,
        bytes: usize,
    ) -> Option<(&[u8], &mut [u8])> {
        let s = self.range(src, bytes, READ).ok()?;
        let d = self.range(dst, bytes, WRITE).ok()?;
        if bytes == 0
            || self.pages[d.start >> 12..=(d.end - 1) >> 12]
                .iter()
                .any(|p| p & EXEC != 0)
        {
            return None;
        }
        let [input, output] = self.data.get_disjoint_mut([s, d]).ok()?;
        Some((input, output))
    }

    /// Bulk forward REP STOS fill.
    pub(crate) fn rep_stos(
        &mut self,
        dst: u32,
        width: usize,
        count: usize,
        val: u32,
    ) -> Result<bool> {
        let Some(bytes) = width.checked_mul(count) else {
            return Ok(false);
        };
        let Some(dst_end) = dst.checked_add(bytes as u32) else {
            return Ok(false);
        };
        if dst_end as usize > self.data.len() {
            return Ok(false);
        }
        let slice = self.bytes_mut(dst, bytes)?;
        match width {
            1 => slice.fill(val as u8),
            2 => {
                let pat = (val as u16).to_le_bytes();
                for chunk in slice.as_chunks_mut::<2>().0.iter_mut() {
                    chunk.copy_from_slice(&pat);
                }
            }
            4 => {
                let pat = val.to_le_bytes();
                for chunk in slice.as_chunks_mut::<4>().0.iter_mut() {
                    chunk.copy_from_slice(&pat);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    // A valid instruction can end on the final byte of an executable page.
    pub(crate) fn fetch(&self, addr: u32) -> Result<&[u8]> {
        if self
            .pages
            .get((addr >> 12) as usize)
            .is_none_or(|flags| flags & EXEC == 0)
        {
            self.range(addr, 1, EXEC)?;
        }
        let start = addr as usize;
        let mut end = (start + 15).min(self.data.len());
        if self.pages[(end - 1) >> 12] & EXEC == 0 {
            end &= !4095;
        }
        Ok(&self.data[start..end])
    }

    #[inline(always)]
    pub fn read_u8(&self, addr: u32) -> Result<u8> {
        let s = addr as usize;
        if let Some(&fl) = self.pages.get(s >> 12) {
            if fl & READ != 0 {
                if let Some(&v) = self.data.get(s) {
                    return Ok(v);
                }
            }
        }
        Ok(self.bytes(addr, 1)?[0])
    }
    #[inline(always)]
    pub fn read_u16(&self, addr: u32) -> Result<u16> {
        let s = addr as usize;
        if (s & 0xfff) <= 4094 {
            if let Some(&fl) = self.pages.get(s >> 12) {
                if fl & READ != 0 {
                    if let Some(b) = self.data.get(s..s + 2) {
                        return Ok(u16::from_le_bytes([b[0], b[1]]));
                    }
                }
            }
        }
        Ok(u16::from_le_bytes(self.bytes(addr, 2)?.try_into().unwrap()))
    }
    #[inline(always)]
    pub fn read_u32(&self, addr: u32) -> Result<u32> {
        let s = addr as usize;
        if (s & 0xfff) <= 4092 {
            if let Some(&fl) = self.pages.get(s >> 12) {
                if fl & READ != 0 {
                    if let Some(b) = self.data.get(s..s + 4) {
                        return Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                    }
                }
            }
        }
        Ok(u32::from_le_bytes(self.bytes(addr, 4)?.try_into().unwrap()))
    }
    #[inline(always)]
    pub fn write_u8(&mut self, addr: u32, v: u8) -> Result<()> {
        let s = addr as usize;
        if let Some(&fl) = self.pages.get(s >> 12) {
            if fl & (WRITE | EXEC) == WRITE {
                if let Some(dst) = self.data.get_mut(s) {
                    *dst = v;
                    return Ok(());
                }
            }
        }
        self.write(addr, &[v])
    }
    #[inline(always)]
    pub fn write_u16(&mut self, addr: u32, v: u16) -> Result<()> {
        let s = addr as usize;
        if (s & 0xfff) <= 4094 {
            if let Some(&fl) = self.pages.get(s >> 12) {
                if fl & (WRITE | EXEC) == WRITE {
                    if let Some(dst) = self.data.get_mut(s..s + 2) {
                        dst.copy_from_slice(&v.to_le_bytes());
                        return Ok(());
                    }
                }
            }
        }
        self.write(addr, &v.to_le_bytes())
    }
    #[inline(always)]
    pub fn write_u32(&mut self, addr: u32, v: u32) -> Result<()> {
        let s = addr as usize;
        if (s & 0xfff) <= 4092 {
            if let Some(&fl) = self.pages.get(s >> 12) {
                if fl & (WRITE | EXEC) == WRITE {
                    if let Some(dst) = self.data.get_mut(s..s + 4) {
                        dst.copy_from_slice(&v.to_le_bytes());
                        return Ok(());
                    }
                }
            }
        }
        self.write(addr, &v.to_le_bytes())
    }

    pub fn string(&self, addr: u32, wide: bool) -> Result<String> {
        let mut units = Vec::new();
        for i in 0..32768 {
            let unit = if wide {
                self.read_u16(addr + i * 2)?
            } else {
                self.read_u8(addr + i)? as u16
            };
            if unit == 0 {
                return Ok(if wide {
                    String::from_utf16_lossy(&units)
                } else {
                    let bytes = units.into_iter().map(|u| u as u8).collect::<Vec<_>>();
                    String::from_utf8(bytes).unwrap_or_else(|e| {
                        encoding_rs::SHIFT_JIS.decode(e.as_bytes()).0.into_owned()
                    })
                });
            }
            units.push(unit);
        }
        Err(format!("unterminated string at {addr:#010x}"))
    }
}
