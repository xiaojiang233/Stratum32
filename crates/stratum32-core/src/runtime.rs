use crate::{
    bridge::{Imports, RETURN, TLS_RETURN},
    cpu::{EAX, ESP},
    memory::*,
    Machine, Result, State,
};

pub const TEB: u32 = 0x10000;
pub const PEB: u32 = 0x11000;
const LDR: u32 = 0x12000;
const PARAMS: u32 = 0x13000;
pub const CMD_A: u32 = 0x14000;
pub const CMD_W: u32 = 0x18000;
const MODULES: u32 = 0x20000;
pub const STACK_SIZE: u32 = 0x100000;

fn unicode(mem: &mut Memory, desc: u32, addr: u32, text: &str) -> Result<()> {
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let len = bytes.len() as u16;
    mem.write_u16(desc, len)?;
    mem.write_u16(desc + 2, len + 2)?;
    mem.write_u32(desc + 4, addr)?;
    mem.write(addr, &bytes)?;
    mem.write_u16(addr + len as u32, 0)
}

pub(crate) fn init(
    mem: &mut Memory,
    base: u32,
    heap: u32,
    imports: &Imports,
    path: &str,
    cmd: &str,
) -> Result<()> {
    if cmd.len() >= 0x4000 || path.len() >= 1024 {
        return Err("command line too long".into());
    }
    let top = mem.size();
    mem.protect(TEB, MODULES + 0x10000 - TEB, RW)?;
    mem.protect(top - STACK_SIZE, STACK_SIZE, RW)?;
    mem.write_u32(TEB, u32::MAX)?;
    mem.write_u32(TEB + 4, top)?;
    mem.write_u32(TEB + 8, top - STACK_SIZE)?;
    mem.write_u32(TEB + 0x18, TEB)?;
    mem.write_u32(TEB + 0x20, 1)?;
    mem.write_u32(TEB + 0x24, 1)?;
    mem.write_u32(TEB + 0x2c, TEB + 0xe10)?;
    mem.write_u32(TEB + 0x30, PEB)?;
    mem.write_u32(PEB + 8, base)?;
    mem.write_u32(PEB + 0x0c, LDR)?;
    mem.write_u32(PEB + 0x10, PARAMS)?;
    mem.write_u32(PEB + 0x18, heap)?;
    for (offset, handle) in [(0x18, 4), (0x1c, 8), (0x20, 12)] {
        mem.write_u32(PARAMS + offset, handle)?;
    }
    unicode(mem, PARAMS + 0x38, PARAMS + 0x100, path)?;
    unicode(mem, PARAMS + 0x40, CMD_W, cmd)?;
    mem.write(CMD_A, cmd.as_bytes())?;
    mem.write_u32(LDR, 0x24)?;
    mem.write_u8(LDR + 4, 1)?;
    let head = LDR + 0x0c;
    let mut prev = head;
    for (idx, (name, addr)) in std::iter::once((path, base))
        .chain(imports.modules.iter().map(|(n, a)| (n.as_str(), *a)))
        .enumerate()
    {
        let entry = MODULES + idx as u32 * 256;
        let short = name.rsplit(['\\', '/']).next().unwrap_or(name);
        if short.encode_utf16().count() > 79 {
            return Err("module basename too long".into());
        }
        mem.write_u32(prev, entry)?;
        mem.write_u32(entry + 4, prev)?;
        mem.write_u32(entry + 0x18, addr)?;
        unicode(mem, entry + 0x2c, entry + 0x60, short)?;
        unicode(mem, entry + 0x24, entry + 0x60, short)?;
        prev = entry;
    }
    mem.write_u32(prev, head)?;
    mem.write_u32(head + 4, prev)?;
    Ok(())
}

impl Machine {
    pub(crate) fn enter(&mut self) -> Result<()> {
        self.cpu.regs[ESP] = self.memory.size() - 16;
        if let Some(callback) = self.callbacks.pop_front() {
            // PIMAGE_TLS_CALLBACK(image, DLL_PROCESS_ATTACH, NULL)
            for arg in [0, 1, self.base, TLS_RETURN] {
                self.cpu.push(&mut self.memory, arg)?;
            }
            self.cpu.eip = callback;
        } else {
            self.cpu.push(&mut self.memory, RETURN)?;
            self.cpu.eip = self.entry;
        }
        Ok(())
    }
    pub(crate) fn returned(&mut self) {
        self.state = State::Exited(self.cpu.regs[EAX]);
    }
}
