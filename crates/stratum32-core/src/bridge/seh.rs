//! Software exceptions (RaiseException). Each handler runs in the normal
//! guest scheduler. Only integer and control CONTEXT fields are advertised.
use super::*;
use crate::cpu::{EBP, EBX, ECX, EDI, EDX, ESI};
const REGISTERS: [(usize, u32); 8] = [
    (EDI, 156),
    (ESI, 160),
    (EBX, 164),
    (EDX, 168),
    (ECX, 172),
    (EAX, 176),
    (EBP, 180),
    (ESP, 196),
];
pub(super) struct Exception {
    call: Option<Call>,
    code: u32,
    flags: u32,
    fault_ip: u32,
    pub(super) record: u32,
    registration: u32,
    depth: u32,
}

fn parse_hex_after(s: &str, needle: &str) -> Option<u32> {
    let tail = s.split_once(needle)?.1;
    let tok = tail
        .split(|c: char| !c.is_ascii_hexdigit() && c != 'x' && c != 'X')
        .next()?;
    let hex = tok
        .strip_prefix("0x")
        .or_else(|| tok.strip_prefix("0X"))
        .unwrap_or(tok);
    u32::from_str_radix(hex, 16).ok()
}

pub(crate) fn try_raise_hardware(m: &mut Machine, err: &str) -> Result<bool> {
    let (code, info): (u32, Vec<u32>) = if err.contains("#DE divide by zero") {
        (0xc000_0094, Vec::new())
    } else if err.contains("#DE quotient overflow") {
        (0xc000_0095, Vec::new())
    } else if let Some(addr) = parse_hex_after(err, "access violation at ")
        .or_else(|| parse_hex_after(err, "memory out of bounds at "))
    {
        let req = parse_hex_after(err, "required ").unwrap_or(0);
        let kind = if req & u32::from(crate::memory::EXEC) != 0 {
            8 // execute
        } else {
            (req & u32::from(crate::memory::WRITE) != 0) as u32
        };
        (0xc000_0005, vec![kind, addr])
    } else {
        return Ok(false);
    };
    let registration = m.memory.read_u32(m.cpu.fs_base).unwrap_or(u32::MAX);
    if registration == u32::MAX && m.win.filter == 0 {
        return Ok(false);
    }
    let fault_ip = m.cpu.eip;
    let p = m.heap.alloc(&mut m.memory, 80 + 716 + 8, true)?;
    if p == 0 {
        return Ok(false);
    }
    let ctx = p + 80;
    let mem = &mut m.memory;
    mem.write_u32(p, code)?;
    mem.write_u32(p + 4, 0)?;
    mem.write_u32(p + 12, fault_ip)?;
    mem.write_u32(p + 16, info.len() as u32)?;
    for (i, v) in info.into_iter().enumerate() {
        mem.write_u32(p + 20 + i as u32 * 4, v)?;
    }
    mem.write_u32(ctx, 0x10003)?;
    for (reg, offset) in REGISTERS {
        mem.write_u32(ctx + offset, m.cpu.regs[reg])?;
    }
    mem.write_u32(ctx + 184, fault_ip)?;
    mem.write_u32(ctx + 192, m.cpu.eflags)?;
    mem.write_u32(ctx + 716, p)?;
    mem.write_u32(ctx + 720, ctx)?;
    Exception {
        call: None,
        code,
        flags: 0,
        fault_ip,
        record: p,
        registration,
        depth: 0,
    }
    .dispatch(m)?;
    Ok(true)
}

pub(super) fn raise(m: &mut Machine, call: Call) -> Result<()> {
    let a = &call.args;
    let count = a[2].min(15);
    let params = m
        .memory
        .bytes(a[3], if count == 0 { 0 } else { count as usize * 4 });
    let args = if count > 0 {
        params?.to_vec()
    } else {
        Vec::new()
    };
    let p = m.heap.alloc(&mut m.memory, 80 + 716 + 8, true)?;
    if p == 0 {
        return Err("no space for EXCEPTION_RECORD".into());
    }
    let ctx = p + 80;
    let mem = &mut m.memory;
    mem.write_u32(p, a[0])?;
    mem.write_u32(p + 4, a[1] & 1)?;
    mem.write_u32(p + 12, call.ret)?;
    mem.write_u32(p + 16, count)?;
    mem.write(p + 20, &args)?;
    mem.write_u32(ctx, 0x10003)?;
    for (reg, offset) in REGISTERS {
        mem.write_u32(ctx + offset, m.cpu.regs[reg])?;
    }
    mem.write_u32(ctx + 184, call.ret)?;
    mem.write_u32(ctx + 192, m.cpu.eflags)?;
    mem.write_u32(ctx + 196, call.next_sp)?;
    mem.write_u32(ctx + 716, p)?;
    mem.write_u32(ctx + 720, ctx)?;
    let registration = mem.read_u32(m.cpu.fs_base)?;
    let (code, flags, fault_ip) = (a[0], a[1] & 1, call.ret);
    Exception {
        call: Some(call),
        code,
        flags,
        fault_ip,
        record: p,
        registration,
        depth: 0,
    }
    .dispatch(m)
}
impl Exception {
    fn dispatch(mut self, m: &mut Machine) -> Result<()> {
        let p = self.record;
        let reg = self.registration;
        if reg == u32::MAX {
            if m.win.filter == 0 {
                return self.unhandled(m);
            }
            m.call_guest(m.win.filter, &[p + 80 + 716], Abi::Stdcall)?;
        } else {
            self.depth += 1;
            let (lo, hi) = m.current_stack_bounds()?;
            if self.depth > 256 || !reg.is_multiple_of(4) || reg < lo || reg > hi.saturating_sub(8)
            {
                return Err(format!("invalid SEH chain at {reg:#x}"));
            }
            let addr = m.memory.read_u32(reg + 4)?;
            m.call_guest(addr, &[p, reg, p + 80, 0], Abi::Cdecl)?;
        }
        m.frames.last_mut().unwrap().resume = Some(Resume::Handler(self));
        Ok(())
    }
    fn unhandled(self, m: &mut Machine) -> Result<()> {
        m.heap.free(self.record);
        Err(format!(
            "unhandled exception {:#010x} at {:#010x}",
            self.code, self.fault_ip
        ))
    }
    pub(super) fn resume(mut self, m: &mut Machine, value: u32) -> Result<()> {
        if self.registration == u32::MAX {
            if value != u32::MAX {
                return self.unhandled(m);
            }
        } else if value == 1 {
            self.registration = m.memory.read_u32(self.registration)?;
            return self.dispatch(m);
        } else if value != 0 {
            return Err(format!("unsupported SEH disposition {value}"));
        }
        if self.flags & 1 != 0 {
            return self.unhandled(m);
        }
        let ctx = self.record + 80;
        if let Some(call) = self.call {
            m.complete_call(call, 0);
        } else {
            m.state = State::Running;
        }
        for (reg, offset) in REGISTERS {
            m.cpu.regs[reg] = m.memory.read_u32(ctx + offset)?;
        }
        m.cpu.eip = m.memory.read_u32(ctx + 184)?;
        m.cpu.eflags = m.memory.read_u32(ctx + 192)? | 2;
        m.heap.free(self.record);
        Ok(())
    }
}

// RtlUnwind runs cleanup handlers below the target before the CRT installs
// its catch frame. Keep the walk resumable across host calls and preemption.
pub(super) struct Unwind {
    call: Call,
    record: u32,
    scratch: u32,
    frames: Vec<(u32, u32, u32)>, // registration, handler, next
}

pub(super) fn unwind(m: &mut Machine, call: Call) -> Result<()> {
    let target = call.args[0];
    let end = if target == 0 { u32::MAX } else { target };
    let mut reg = m.memory.read_u32(m.cpu.fs_base)?;
    let (lo, hi) = m.current_stack_bounds()?;
    let mut frames = Vec::new();
    // Validate the path before changing the chain. In particular the target
    // may not be on this thread's stack, or an old registration may loop.
    while reg != end {
        if frames.len() >= 256 || !reg.is_multiple_of(4) || reg < lo || reg > hi.saturating_sub(8) {
            return Err(format!("invalid unwind chain at {reg:#x}"));
        }
        let next = m.memory.read_u32(reg)?;
        if next <= reg {
            return Err(format!("nonascending unwind chain at {reg:#x}"));
        }
        frames.push((reg, m.memory.read_u32(reg + 4)?, next));
        reg = next;
    }
    if end != u32::MAX && (!end.is_multiple_of(4) || end < lo || end > hi.saturating_sub(8)) {
        return Err(format!("invalid unwind target {target:#x}"));
    }
    let supplied = call.args[2];
    let mut flags = 2; // EXCEPTION_UNWINDING
    if target == 0 {
        flags |= 4;
    }
    if supplied != 0 {
        m.memory.bytes(supplied, 80)?;
        flags |= m.memory.read_u32(supplied + 4)?;
        m.memory.check_write(supplied + 4, 4)?;
    }
    let scratch = m.heap.alloc(&mut m.memory, 80 + 716 + 4, true)?;
    if scratch == 0 {
        return Err("no space for unwind context".into());
    }
    let record = if supplied != 0 {
        supplied
    } else {
        m.memory.write_u32(scratch, 0xc0000027)?; // STATUS_UNWIND
        m.memory.write_u32(scratch + 12, call.ret)?;
        scratch
    };
    m.memory.write_u32(record + 4, flags)?;
    let ctx = scratch + 80;
    m.memory.write_u32(ctx, 0x10003)?;
    for (r, offset) in REGISTERS {
        m.memory.write_u32(ctx + offset, m.cpu.regs[r])?;
    }
    m.memory.write_u32(ctx + 176, call.args[3])?;
    m.memory.write_u32(ctx + 184, call.ret)?;
    m.memory.write_u32(ctx + 192, m.cpu.eflags)?;
    m.memory.write_u32(ctx + 196, call.next_sp)?;
    frames.reverse();
    Unwind {
        call,
        record,
        scratch,
        frames,
    }
    .dispatch(m)
}

impl Unwind {
    fn dispatch(self, m: &mut Machine) -> Result<()> {
        let Some(&(registration, handler, _)) = self.frames.last() else {
            m.heap.free(self.scratch);
            let result = self.call.args[3];
            // On i386 the caller resumes after the RtlUnwind call.
            m.complete_call(self.call, result);
            return Ok(());
        };
        let ctx = self.scratch + 80;
        if let Err(e) = m.call_guest(
            handler,
            &[self.record, registration, ctx, ctx + 716],
            Abi::Cdecl,
        ) {
            m.heap.free(self.scratch);
            return Err(e);
        }
        m.frames.last_mut().unwrap().resume = Some(Resume::Unwind(self));
        Ok(())
    }

    pub(super) fn resume(mut self, m: &mut Machine, disposition: u32) -> Result<()> {
        if disposition != 1 {
            m.heap.free(self.scratch);
            return Err(format!("unsupported unwind disposition {disposition}"));
        }
        let (_, _, next) = self.frames.pop().unwrap();
        m.memory.write_u32(m.cpu.fs_base, next)?;
        self.dispatch(m)
    }
}
