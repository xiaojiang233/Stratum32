//! PE32/i386 image mapping. All offsets from the file are checked before use.
use crate::{bridge::Imports, memory::*, Result};
use std::collections::BTreeMap;

#[derive(Default, Clone)]
pub(crate) struct ExportTable {
    pub ordinal_base: u32,
    pub functions: Vec<u32>, // RVAs (0 if unused or forwarder)
    pub names: BTreeMap<String, usize>,
    pub forwarders: BTreeMap<usize, (String, String)>,
}

impl ExportTable {
    pub fn lookup(&self, base: u32, proc_name: &str) -> Option<ExportHit> {
        let idx = if let Some(ord_str) = proc_name.strip_prefix('#') {
            let ord = ord_str.parse::<u32>().ok()?;
            usize::try_from(ord.checked_sub(self.ordinal_base)?).ok()?
        } else {
            *self.names.get(proc_name)?
        };
        if let Some((dll, sym)) = self.forwarders.get(&idx) {
            return Some(ExportHit::Forward(dll.clone(), sym.clone()));
        }
        let rva = *self.functions.get(idx)?;
        (rva != 0).then_some(ExportHit::Addr(base + rva))
    }
}

pub(crate) enum ExportHit {
    Addr(u32),
    Forward(String, String),
}

pub(crate) struct Image {
    pub base: u32,
    pub entry: u32,
    pub end: u32,
    pub rsrc: (u32, u32),
    pub tls: Vec<u32>,
    pub exports: ExportTable,
}

struct File<'a>(&'a [u8]);
impl<'a> File<'a> {
    fn slice(&self, offset: usize, len: usize) -> Result<&'a [u8]> {
        self.0
            .get(offset..offset.saturating_add(len))
            .ok_or_else(|| format!("truncated PE at {offset:#x}"))
    }
    fn u16(&self, offset: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(
            self.slice(offset, 2)?.try_into().unwrap(),
        ))
    }
    fn u32(&self, offset: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.slice(offset, 4)?.try_into().unwrap(),
        ))
    }
}

impl Image {
    fn va(&self, rva: u32, size: u32) -> Result<u32> {
        if rva
            .checked_add(size)
            .is_none_or(|end| end > self.end - self.base)
        {
            return Err(format!("PE RVA outside image: {rva:#x} + {size:#x}"));
        }
        Ok(self.base + rva)
    }

    fn relocate(&self, mem: &mut Memory, dir: (u32, u32), delta: u32) -> Result<()> {
        let (mut pos, size) = dir;
        if size == 0 && delta != 0 {
            return Err("relocations required but .reloc missing".into());
        }
        let end = pos + size;
        while pos < end {
            if end - pos < 8 {
                return Err("truncated relocation block".into());
            }
            let page = mem.read_u32(pos)?;
            let len = mem.read_u32(pos + 4)?;
            if len < 8 || len > end - pos || len & 1 != 0 {
                return Err("bad relocation size".into());
            }
            for at in (pos + 8..pos + len).step_by(2) {
                let item = mem.read_u16(at)? as u32;
                match item >> 12 {
                    0 => continue, // ABSOLUTE padding
                    3 => {
                        let rva = page.checked_add(item & 4095).ok_or("relocation overflow")?;
                        let va = self.va(rva, 4)?;
                        mem.write_u32(va, mem.read_u32(va)?.wrapping_add(delta))?;
                    }
                    kind => return Err(format!("unsupported PE relocation type {kind}")),
                }
            }
            pos += len;
        }
        Ok(())
    }

    fn bind(
        &self,
        mem: &mut Memory,
        dir: (u32, u32),
        resolve: &mut dyn FnMut(&str, &str) -> Result<u32>,
    ) -> Result<()> {
        let (mut pos, size) = dir;
        if size == 0 {
            return Ok(());
        }
        let end = pos + size;
        while end - pos >= 20 {
            let lookup = mem.read_u32(pos)?;
            let name = mem.read_u32(pos + 12)?;
            let iat = mem.read_u32(pos + 16)?;
            if name == 0 && lookup == 0 && iat == 0 {
                return Ok(());
            }
            if name == 0 || iat == 0 {
                return Err("invalid import descriptor".into());
            }
            let dll = mem.string(self.va(name, 1)?, false)?;
            let mut src = if lookup == 0 { iat } else { lookup };
            let mut dst = iat;
            loop {
                let value = mem.read_u32(self.va(src, 4)?)?;
                if value == 0 {
                    break;
                }
                let proc = if value & 0x8000_0000 != 0 {
                    format!("#{}", value & 0xffff)
                } else {
                    mem.string(self.va(value, 3)? + 2, false)?
                };
                let addr = resolve(&dll, &proc)?;
                mem.write_u32(self.va(dst, 4)?, addr)?;
                src += 4;
                dst += 4;
            }
            pos += 20;
        }
        Err("unterminated import directory".into())
    }

    fn read_exports(&mut self, mem: &Memory, dir: (u32, u32)) -> Result<()> {
        let (exp, size) = dir;
        if size == 0 {
            return Ok(());
        }
        if size < 40 {
            return Err("truncated export directory".into());
        }
        let exp_end = exp.checked_add(size).ok_or("export directory overflow")?;
        let ordinal_base = mem.read_u32(exp + 16)?;
        let num_funcs = mem.read_u32(exp + 20)? as usize;
        let num_names = mem.read_u32(exp + 24)? as usize;
        if num_funcs > 65536 || num_names > 65536 {
            return Err("export table too large".into());
        }
        let funcs_va = self.va(mem.read_u32(exp + 28)?, (num_funcs * 4) as u32)?;
        let mut functions = Vec::with_capacity(num_funcs);
        let mut forwarders = BTreeMap::new();
        for i in 0..num_funcs {
            let rva = mem.read_u32(funcs_va + i as u32 * 4)?;
            let target = self.base.wrapping_add(rva);
            if rva != 0 && target >= exp && target < exp_end {
                let fwd = mem.string(target, false)?;
                if let Some((dll, sym)) = fwd.rsplit_once('.') {
                    let mut dll = dll.to_ascii_lowercase();
                    if !dll.contains('.') {
                        dll.push_str(".dll");
                    }
                    forwarders.insert(i, (dll, sym.to_string()));
                }
                functions.push(0);
            } else {
                functions.push(rva);
            }
        }
        let mut names = BTreeMap::new();
        if num_names != 0 {
            let names_va = self.va(mem.read_u32(exp + 32)?, (num_names * 4) as u32)?;
            let ords_va = self.va(mem.read_u32(exp + 36)?, (num_names * 2) as u32)?;
            for i in 0..num_names {
                let name_rva = mem.read_u32(names_va + i as u32 * 4)?;
                let name = mem.string(self.va(name_rva, 1)?, false)?;
                let idx = mem.read_u16(ords_va + i as u32 * 2)? as usize;
                if idx < num_funcs {
                    names.insert(name, idx);
                }
            }
        }
        self.exports = ExportTable {
            ordinal_base,
            functions,
            names,
            forwarders,
        };
        Ok(())
    }

    fn read_tls(&mut self, mem: &Memory, dir: (u32, u32)) -> Result<()> {
        let (tls, size) = dir;
        if size == 0 {
            return Ok(());
        }
        if size < 24 {
            return Err("truncated TLS directory".into());
        }
        // AddressOfCallBacks and its entries are relocated VAs, not RVAs.
        let mut slot = mem.read_u32(tls + 12)?;
        if slot == 0 {
            return Ok(());
        }
        loop {
            self.va(slot.wrapping_sub(self.base), 4)?;
            let func = mem.read_u32(slot)?;
            if func == 0 {
                return Ok(());
            }
            self.va(func.wrapping_sub(self.base), 1)?;
            if self.tls.len() == 4096 {
                return Err("too many TLS callbacks".into());
            }
            self.tls.push(func);
            slot += 4;
        }
    }
}

pub(crate) const MIN_IMAGE: u32 = 0x30000;

pub(crate) fn image_size(bytes: &[u8]) -> Result<u32> {
    let f = File(bytes);
    if f.slice(0, 2)? != b"MZ" {
        return Err("missing MZ signature".into());
    }
    let pe = f.u32(0x3c)? as usize;
    if f.slice(pe, 24)?[..4] != *b"PE\0\0" || f.u16(pe + 4)? != 0x14c {
        return Err("expected i386 PE32".into());
    }
    let opt = pe + 24;
    let opt_len = f.u16(pe + 20)? as usize;
    if opt_len < 96 || f.u16(opt)? != 0x10b {
        return Err("invalid PE32 OptionalHeader".into());
    }
    let raw_size = f.u32(opt + 56)?;
    if raw_size == 0 {
        return Err("invalid PE image size".into());
    }
    align(raw_size, PAGE)
}

pub(crate) fn load(
    bytes: &[u8],
    mem: &mut Memory,
    limit: u32,
    at: Option<u32>,
    imports: &mut Imports,
) -> Result<Image> {
    load_with_resolver(bytes, mem, limit, at, &mut |dll, proc| {
        imports.bind(dll, proc)
    })
}

pub(crate) fn load_with_resolver(
    bytes: &[u8],
    mem: &mut Memory,
    limit: u32,
    at: Option<u32>,
    resolve: &mut dyn FnMut(&str, &str) -> Result<u32>,
) -> Result<Image> {
    let f = File(bytes);
    if f.slice(0, 2)? != b"MZ" {
        return Err("missing MZ signature".into());
    }
    let pe = f.u32(0x3c)? as usize;
    if f.slice(pe, 24)?[..4] != *b"PE\0\0" {
        return Err("missing PE signature".into());
    }
    if f.u16(pe + 4)? != 0x14c {
        return Err("expected i386 PE32".into());
    }
    let count = f.u16(pe + 6)? as usize;
    let opt = pe + 24;
    let opt_len = f.u16(pe + 20)? as usize;
    f.slice(opt, opt_len)?;
    if opt_len < 96 || f.u16(opt)? != 0x10b {
        return Err("invalid PE32 OptionalHeader".into());
    }
    let preferred = f.u32(opt + 28)?;
    let raw_size = f.u32(opt + 56)?;
    if raw_size == 0 {
        return Err("invalid PE image size".into());
    }
    // Windows NT rounds SizeOfImage up to SectionAlignment/PAGE (e.g. PuTTY 0.70 has 0xc2400).
    let size = align(raw_size, PAGE)?;
    let headers = f.u32(opt + 60)?;
    let entry_rva = f.u32(opt + 16)?;
    let fits = |addr: u32| {
        addr >= MIN_IMAGE
            && addr.is_multiple_of(PAGE)
            && addr.checked_add(size).is_some_and(|e| e <= limit)
    };
    let base = at.unwrap_or(if fits(preferred) { preferred } else { 0x100000 });
    if !fits(base) || headers > size {
        return Err("invalid PE image size or base outside guest memory".into());
    }
    let mut img = Image {
        base,
        end: base + size,
        entry: 0,
        rsrc: (0, 0),
        tls: Vec::new(),
        exports: ExportTable::default(),
    };
    if entry_rva != 0 {
        img.entry = img.va(entry_rva, 1)?;
    }
    let dirs = f.u32(opt + 92)? as usize;
    if dirs > (opt_len - 96) / 8 {
        return Err("truncated PE data directories".into());
    }
    let dir = |index: usize| -> Result<(u32, u32)> {
        if index >= dirs {
            return Ok((0, 0));
        }
        let off = opt + 96 + index * 8;
        let (rva, len) = (f.u32(off)?, f.u32(off + 4)?);
        if len == 0 {
            return Ok((0, 0));
        }
        if rva == 0 {
            return Err("null PE directory RVA".into());
        }
        Ok((img.va(rva, len)?, len))
    };
    let (export, import, rsrc, reloc, tls) = (dir(0)?, dir(1)?, dir(2)?, dir(5)?, dir(9)?);
    img.rsrc = rsrc;
    let table = opt + opt_len;
    if count == 0 || count > 96 || table + count * 40 > headers as usize {
        return Err("invalid PE section table".into());
    }
    mem.protect(base, size, RW)?;
    mem.write(base, f.slice(0, headers as usize)?)?;
    let mut sections = Vec::new();
    let mut next = align(headers, PAGE)?;
    for i in 0..count {
        let s = table + i * 40;
        let rva = f.u32(s + 12)?;
        let raw = f.u32(s + 16)?;
        let len = f.u32(s + 8)?.max(raw);
        if len == 0 {
            continue;
        }
        if rva < next || !rva.is_multiple_of(PAGE) {
            return Err("overlapping or unaligned section".into());
        }
        let va = img.va(rva, len)?;
        next = align(rva + len, PAGE)?;
        if raw != 0 {
            mem.write(va, f.slice(f.u32(s + 20)? as usize, raw as usize)?)?;
        }
        let bits = f.u32(s + 36)?;
        let mut flags = 0;
        if bits & 0x4000_0000 != 0 {
            flags |= READ;
        }
        if bits & 0x8000_0000 != 0 {
            flags |= WRITE;
        }
        if bits & 0x2000_0000 != 0 {
            flags |= EXEC;
        }
        sections.push((va, len, flags));
    }
    img.relocate(mem, reloc, base.wrapping_sub(preferred))?;
    img.read_exports(mem, export)?;
    img.bind(mem, import, resolve)?;
    img.read_tls(mem, tls)?;
    mem.protect(base, size, 0)?;
    mem.protect(base, headers, READ)?;
    for (start, len, flags) in sections {
        mem.protect(start, len, flags)?;
    }
    if img.entry != 0 {
        mem.fetch(img.entry)?;
    }
    Ok(img)
}

/// Inspect the PE32 Import Directory statically without executing the image.
pub(crate) fn inspect_imports(bytes: &[u8]) -> Result<Vec<(String, Vec<String>)>> {
    inspect_import_directory(bytes, true)
}

pub(crate) fn dependencies(bytes: &[u8]) -> Result<Vec<String>> {
    Ok(inspect_import_directory(bytes, false)?
        .into_iter()
        .map(|(dll, _)| dll)
        .collect())
}

fn inspect_import_directory(bytes: &[u8], symbols: bool) -> Result<Vec<(String, Vec<String>)>> {
    let f = File(bytes);
    if f.slice(0, 2)? != b"MZ" {
        return Err("missing MZ signature".into());
    }
    let pe = f.u32(0x3c)? as usize;
    if f.slice(pe, 24)?[..4] != *b"PE\0\0" || f.u16(pe + 4)? != 0x14c {
        return Err("expected i386 PE32".into());
    }
    let count = f.u16(pe + 6)? as usize;
    let opt = pe + 24;
    let opt_len = f.u16(pe + 20)? as usize;
    f.slice(opt, opt_len)?;
    if opt_len < 96 || f.u16(opt)? != 0x10b {
        return Err("invalid PE32 OptionalHeader".into());
    }
    let dirs = f.u32(opt + 92)? as usize;
    if dirs < 2 || dirs > (opt_len - 96) / 8 {
        return Ok(Vec::new());
    }
    let imp_rva = f.u32(opt + 96 + 8)?;
    let imp_size = f.u32(opt + 96 + 12)?;
    if imp_rva == 0 || imp_size == 0 {
        return Ok(Vec::new());
    }
    let table = opt + opt_len;
    let mut sections = Vec::with_capacity(count);
    for i in 0..count {
        let s = table + i * 40;
        let va = f.u32(s + 12)?;
        let raw_size = f.u32(s + 16)?;
        let raw_ptr = f.u32(s + 20)?;
        let vsize = f.u32(s + 8)?.max(raw_size);
        sections.push((va, vsize, raw_ptr, raw_size));
    }
    let rva_to_off = |rva: u32| -> Option<usize> {
        for &(va, vsize, raw_ptr, raw_size) in &sections {
            if rva >= va && rva < va.saturating_add(vsize) {
                let delta = rva - va;
                if delta < raw_size {
                    let off = raw_ptr.checked_add(delta)? as usize;
                    return (off < bytes.len()).then_some(off);
                }
            }
        }
        None
    };
    let read_cstr = |rva: u32| -> Result<String> {
        let start = rva_to_off(rva).ok_or_else(|| format!("unmapped import RVA {rva:#x}"))?;
        let end = bytes[start..]
            .iter()
            .position(|&b| b == 0)
            .ok_or("unterminated import string")?;
        Ok(String::from_utf8_lossy(&bytes[start..start + end]).into_owned())
    };
    let mut pos = rva_to_off(imp_rva).ok_or("import directory outside raw sections")?;
    let mut out = Vec::new();
    let end = pos.saturating_add(imp_size as usize).min(bytes.len());
    while end.saturating_sub(pos) >= 20 {
        let lookup = f.u32(pos)?;
        let name_rva = f.u32(pos + 12)?;
        let iat = f.u32(pos + 16)?;
        if lookup == 0 && name_rva == 0 && iat == 0 {
            break;
        }
        let dll = read_cstr(name_rva)?;
        pos += 20;
        if !symbols {
            out.push((dll, Vec::new()));
            continue;
        }
        let mut thunk_rva = if lookup != 0 { lookup } else { iat };
        let mut syms = Vec::new();
        while let Some(off) = rva_to_off(thunk_rva) {
            if bytes.len() - off < 4 {
                break;
            }
            let val = f.u32(off)?;
            if val == 0 {
                break;
            }
            if val & 0x8000_0000 != 0 {
                syms.push(format!("#{}", val & 0xffff));
            } else {
                syms.push(read_cstr(val + 2)?);
            }
            thunk_rva = thunk_rva
                .checked_add(4)
                .ok_or("import thunk RVA overflow")?;
        }
        out.push((dll, syms));
    }
    Ok(out)
}
