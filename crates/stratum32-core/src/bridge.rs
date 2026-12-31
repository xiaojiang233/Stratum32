use crate::{
    cpu::{Cpu, EAX, ESP},
    hle, Machine, Output, Result, State, Yield,
};
use std::collections::BTreeMap;

mod seh;
pub(crate) use seh::try_raise_hardware;
#[cfg(test)]
mod tests;

pub const THUNK_BASE: u32 = 0x7f00_0000;
pub(crate) const RETURN: u32 = THUNK_BASE - 4;
pub(crate) const TLS_RETURN: u32 = THUNK_BASE - 8;
pub(crate) const THREAD_RETURN: u32 = THUNK_BASE - 12;

#[derive(Clone)]
pub(crate) struct Symbol {
    pub dll: String,
    pub name: String,
}

pub(crate) struct Imports {
    pub modules: Vec<(String, u32)>,
    symbols: Vec<Symbol>,
    lookup: BTreeMap<(String, String), u32>,
}

impl Imports {
    pub fn new() -> Self {
        Self {
            modules: vec![
                ("kernel32.dll".into(), 0x7000_0000),
                ("ntdll.dll".into(), 0x7001_0000),
            ],
            symbols: vec![],
            lookup: BTreeMap::new(),
        }
    }
    pub fn module(&self, name: &str) -> Option<u32> {
        self.modules
            .iter()
            .find(|(dll, _)| dll.eq_ignore_ascii_case(name))
            .map(|v| v.1)
    }
    pub fn ensure_module(&mut self, name: &str) -> Result<u32> {
        if let Some(h) = self.module(name) {
            return Ok(h);
        }
        if self.modules.len() >= 254 {
            return Err("too many imported DLLs".into());
        }
        let h = 0x7000_0000 + (self.modules.len() as u32) * 0x10000;
        self.modules.push((name.to_ascii_lowercase(), h));
        Ok(h)
    }
    pub fn find(&self, dll: &str, name: &str) -> Option<u32> {
        self.lookup
            .get(&(dll.to_ascii_lowercase(), name.to_owned()))
            .copied()
    }
    pub fn bind(&mut self, dll: &str, name: &str) -> Result<u32> {
        if dll.is_empty() || name.is_empty() || dll.len() > 255 || name.len() > 4096 {
            return Err("invalid import name or length".into());
        }
        let dll = dll.to_ascii_lowercase();
        let key = (dll.clone(), name.to_owned());
        if let Some(addr) = self.lookup.get(&key) {
            return Ok(*addr);
        }
        if self.module(&dll).is_none() {
            if self.modules.len() >= 254 {
                return Err("too many modules".into());
            }
            self.modules.push((
                dll.clone(),
                0x7000_0000 + self.modules.len() as u32 * 0x10000,
            ));
        }
        if self.symbols.len() >= 65536 {
            return Err("too many imports".into());
        }
        let addr = THUNK_BASE + 4 * self.symbols.len() as u32;
        self.lookup.insert(key, addr);
        self.symbols.push(Symbol {
            dll,
            name: name.to_owned(),
        });
        Ok(addr)
    }
}

pub(crate) const GUEST_RETURN: u32 = 0x7fff_fff0;

#[derive(Clone, Copy)]
pub enum Abi {
    Stdcall,
    Cdecl,
}

type Finish = fn(&mut Machine, [u32; 4], u32) -> Result<u32>;
pub(crate) type InvokeFinish = fn(&mut Machine, &Call, u32) -> Result<InvokeOutcome>;

pub(crate) enum InvokeOutcome {
    Done(u32),
    Next { addr: u32, args: Vec<u32>, abi: Abi },
}

pub(crate) enum Action {
    Return(u32),
    ExitThread(u32),
    Raise,
    Unwind,
    Wait,
    WaitCriticalSection(u32),
    Block {
        handles: Vec<u32>,
        msg_queue: bool,
        wait_all: bool,
        timeout_ms: u32,
    },
    Callback {
        addr: u32,
        args: [u32; 4],
        finish: Finish,
    },
    Invoke {
        addr: u32,
        args: Vec<u32>,
        abi: Abi,
        finish: InvokeFinish,
    },
}

pub(crate) struct Call {
    pub label: String,
    pub args: Vec<u32>,
    pub ret: u32,
    pub next_sp: u32,
}

enum Resume {
    Window(Call, [u32; 4], Finish),
    Invoke(Call, InvokeFinish),
    Handler(seh::Exception),
    Unwind(seh::Unwind),
    Jump(u32),
}
pub(crate) struct Frame {
    saved: Cpu,
    expected_sp: u32,
    resume: Option<Resume>,
}

impl Machine {
    /// Schedule a guest call, then step/run_slice through any yields until
    /// CallbackReturned(result). No recursive host-side execution loop.
    pub fn call_guest(&mut self, addr: u32, args: &[u32], calling_conv: Abi) -> Result<()> {
        if matches!(self.state, State::Exited(_)) || self.frames.len() >= 64 {
            return Err("guest callback after exit or nesting limit exceeded".into());
        }
        if addr < THUNK_BASE {
            self.memory.fetch(addr)?;
        } else if !(addr - THUNK_BASE).is_multiple_of(4)
            || ((addr - THUNK_BASE) / 4) as usize >= self.imports.symbols.len()
        {
            return Err(format!("invalid guest callback address {addr:#010x}"));
        }
        let sp = self.cpu.regs[ESP];
        let size = u32::try_from(args.len())
            .ok()
            .and_then(|n| n.checked_mul(4))
            .and_then(|n| n.checked_add(4))
            .ok_or("callback arguments too large")?;
        let (stack_lo, _) = self.current_stack_bounds()?;
        let start = sp
            .checked_sub(size)
            .filter(|&p| p >= stack_lo)
            .ok_or("guest callback stack overflow")?;
        let stack = self.memory.bytes_mut(start, size as usize)?;
        stack[..4].copy_from_slice(&GUEST_RETURN.to_le_bytes());
        for (slot, arg) in stack[4..].as_chunks_mut::<4>().0.iter_mut().zip(args) {
            slot.copy_from_slice(&arg.to_le_bytes());
        }
        self.frames.push(Frame {
            saved: self.cpu.clone(),
            expected_sp: match calling_conv {
                Abi::Stdcall => sp,
                Abi::Cdecl => start + 4,
            },
            resume: None,
        });
        self.cpu.regs[ESP] = start;
        self.cpu.eip = addr;
        self.state = State::Running;
        Ok(())
    }

    // A guest SEH handler can transfer to a catch block by restoring ESP
    // and jumping, without ever returning to GUEST_RETURN. That discards
    // its synthetic call frame, not the surrounding Win32 callback.
    pub(crate) fn discard_unwound_handlers(&mut self) {
        if self.cpu.eip == GUEST_RETURN {
            return;
        }
        while self.frames.last().is_some_and(|f| {
            matches!(f.resume, Some(Resume::Handler(_))) && self.cpu.regs[ESP] >= f.saved.regs[ESP]
        }) {
            if let Some(Resume::Handler(exception)) = self.frames.pop().unwrap().resume {
                self.heap.free(exception.record);
            }
        }
    }

    pub(crate) fn finish_guest(&mut self) -> Result<()> {
        let frame = self.frames.pop().ok_or("unexpected callback return")?;
        let result = self.cpu.regs[EAX];
        let sp = self.cpu.regs[ESP];
        self.cpu = frame.saved;
        if sp != frame.expected_sp {
            return Err(format!(
                "guest callback ESP={sp:#010x}, expected {:#010x}",
                frame.expected_sp
            ));
        }
        match frame.resume {
            Some(Resume::Window(call, args, finish)) => {
                let value =
                    finish(self, args, result).map_err(|e| format!("{}: {e}", call.label))?;
                self.complete_call(call, value);
            }
            Some(Resume::Invoke(call, finish)) => {
                match finish(self, &call, result).map_err(|e| format!("{}: {e}", call.label))? {
                    InvokeOutcome::Done(value) => {
                        if !matches!(self.state, State::Exited(_)) {
                            self.complete_call(call, value);
                        }
                    }
                    InvokeOutcome::Next { addr, args, abi } => {
                        self.call_guest(addr, &args, abi)
                            .map_err(|e| format!("{}: {e}", call.label))?;
                        self.frames.last_mut().unwrap().resume = Some(Resume::Invoke(call, finish));
                    }
                }
            }
            Some(Resume::Handler(exception)) => return exception.resume(self, result),
            Some(Resume::Unwind(unwind)) => return unwind.resume(self, result),
            Some(Resume::Jump(va)) => {
                self.cpu.eip = va;
                self.state = State::Running;
            }
            None => self.state = State::CallbackReturned(result),
        }
        Ok(())
    }

    pub(crate) fn dispatch(&mut self) -> Result<()> {
        let index = self.cpu.eip - THUNK_BASE;
        let s = self
            .imports
            .symbols
            .get((index / 4) as usize)
            .filter(|_| index.is_multiple_of(4))
            .ok_or("invalid thunk address")?
            .clone();
        let label = format!("{}!{}", s.dll, s.name);
        if s.dll == "msvcrt.dll" && s.name == "_EH_prolog" {
            // MSVC6 naked helper: EAX holds handler VA; sets up FS:[0] SEH frame and EBP.
            let sp = self.cpu.regs[crate::cpu::ESP];
            let ret = self.memory.read_u32(sp)?;
            let old_ebp = self.cpu.regs[crate::cpu::EBP];
            let old_seh = self.memory.read_u32(self.cpu.fs_base)?;
            let handler = self.cpu.regs[EAX];
            self.memory.write_u32(sp, old_ebp)?;
            self.cpu.regs[crate::cpu::EBP] = sp;
            self.memory.write_u32(sp - 4, u32::MAX)?;
            self.memory.write_u32(sp - 8, handler)?;
            self.memory.write_u32(sp - 12, old_seh)?;
            self.memory.write_u32(self.cpu.fs_base, sp - 12)?;
            self.cpu.regs[crate::cpu::ESP] = sp - 12;
            self.cpu.eip = ret;
            return Ok(());
        }
        let Some((abi, argc)) = hle::signature(&s) else {
            // Try lazily binding static imports against real PE32 DLLs mounted in VFS (e.g. cards.dll).
            if !hle::is_builtin_dll(&s.dll) && crate::loader::request_deferred_dll(self, &s.dll) {
                self.state = State::Yield(Yield::Message);
                return Ok(());
            }
            if let Some(base) = crate::loader::load_dll_recursive(self, &s.dll)? {
                if let Some(va) = crate::loader::resolve_proc(self, base, &s.name, 0)? {
                    if !self.win.loader.pending_init.is_empty() {
                        let first = self.win.loader.pending_init.remove(0);
                        let entry = self.win.loader.by_base(first).map_or(0, |md| md.entry);
                        if entry != 0 {
                            self.call_guest(entry, &[first, 1, 0], Abi::Stdcall)?;
                            self.frames.last_mut().unwrap().resume = Some(Resume::Jump(va));
                            return Ok(());
                        }
                    }
                    self.cpu.eip = va;
                    return Ok(());
                }
            }
            return Err(format!("unimplemented API {label}"));
        };
        let sp = self.cpu.regs[ESP];
        let ret = self.memory.read_u32(sp)?;
        let args = (1..=argc)
            .map(|n| self.memory.read_u32(sp + n * 4))
            .collect::<Result<Vec<_>>>()?;

        let next_sp = sp
            + 4
            + match abi {
                Abi::Stdcall => argc * 4,
                Abi::Cdecl => 0,
            };
        let action = hle::invoke(self, &s, &args).map_err(|e| format!("{label}: {e}"))?;
        let call = Call {
            label,
            args,
            ret,
            next_sp,
        };
        match action {
            Action::ExitThread(code) => {
                self.complete_call(call, code);
                return self.exit_current_thread();
            }
            Action::Raise => return seh::raise(self, call),
            Action::Unwind => return seh::unwind(self, call),
            Action::Return(value) => self.complete_call(call, value),
            // Retry the same thunk with its original arguments once a message matches.
            Action::Wait => self.state = State::Yield(Yield::Message),
            Action::WaitCriticalSection(ptr) => {
                self.block_current(call, crate::thread::WaitKind::CriticalSection(ptr));
            }
            Action::Block {
                handles,
                msg_queue,
                wait_all,
                timeout_ms,
            } => {
                let deadline_us = (timeout_ms != u32::MAX)
                    .then(|| self.clock_us.saturating_add(timeout_ms as u64 * 1000));
                if let Some(val) = self.try_satisfy_wait(
                    self.sched.active_tid,
                    &handles,
                    msg_queue,
                    wait_all,
                    deadline_us,
                ) {
                    self.complete_call(call, val);
                } else {
                    self.block_current(
                        call,
                        crate::thread::WaitKind::Objects {
                            handles,
                            msg_queue,
                            wait_all,
                            deadline_us,
                        },
                    );
                }
            }
            Action::Callback { addr, args, finish } => {
                self.call_guest(addr, &args, Abi::Stdcall)
                    .map_err(|e| format!("{}: {e}", call.label))?;
                self.frames.last_mut().unwrap().resume = Some(Resume::Window(call, args, finish));
            }
            Action::Invoke {
                addr,
                args,
                abi,
                finish,
            } => {
                self.call_guest(addr, &args, abi)
                    .map_err(|e| format!("{}: {e}", call.label))?;
                self.frames.last_mut().unwrap().resume = Some(Resume::Invoke(call, finish));
            }
        }
        Ok(())
    }

    pub(crate) fn complete_call(&mut self, call: Call, result: u32) {
        let Call {
            label,
            args,
            ret,
            next_sp,
        } = call;
        if self.trace {
            let params = args
                .iter()
                .map(|v| format!("{v:#010x}"))
                .collect::<Vec<_>>()
                .join(", ");
            self.output.push(Output::Trace(format!(
                "{label}({params}) -> {result:#010x}"
            )));
        }
        self.cpu.regs[EAX] = result;

        self.cpu.regs[ESP] = next_sp;
        self.cpu.eip = ret;
    }
}
