mod advapi32;
mod controls;
mod gdi32;
mod imm32;
mod kernel32;
pub(crate) mod msvcrt;
mod ntdll;
mod ole32;
mod oleaut32;
mod shell;
mod shlwapi;
mod user32;
mod version;
pub(crate) mod win2k;
mod win2k_user;
pub(crate) mod wininet;
pub(crate) mod winmm;
pub(crate) mod wsock;
use crate::{
    bridge::{Abi, Action, Symbol},
    Machine, Result,
};

pub(crate) fn is_builtin_dll(name: &str) -> bool {
    matches!(
        name,
        "kernel32.dll"
            | "ntdll.dll"
            | "user32.dll"
            | "gdi32.dll"
            | "opengl32.dll"
            | "glu32.dll"
            | "advapi32.dll"
            | "msvcrt.dll"
            | "comctl32.dll"
            | "comdlg32.dll"
            | "shell32.dll"
            | "shlwapi.dll"
            | "ole32.dll"
            | "oleaut32.dll"
            | "wininet.dll"
            | "winmm.dll"
            | "avifil32.dll"
            | "version.dll"
            | "ws2_32.dll"
            | "wsock32.dll"
            | "imm32.dll"
            | "ddraw.dll"
            | "d3d9.dll"
            | "d3d8.dll"
            | "dinput8.dll"
            | "dsound.dll"
    )
}

pub(crate) fn signature(s: &Symbol) -> Option<(Abi, u32)> {
    if let Some(n) = crate::dx::gl::argc(&s.dll, &s.name) {
        return Some((Abi::Stdcall, n));
    }
    match s.dll.as_str() {
        "avifil32.dll" if matches!(s.name.as_str(), "AVIFileInit" | "AVIFileExit") => {
            Some((Abi::Stdcall, 0))
        }
        "advapi32.dll" => advapi32::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "d3d9.dll" | "d3d8.dll" | "ddraw.dll" | "dinput8.dll" | "dsound.dll" => {
            crate::dx::argc(&s.dll, &s.name).map(|n| (Abi::Stdcall, n))
        }
        "ntdll.dll" => ntdll::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "kernel32.dll" => kernel32::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "user32.dll" => user32::argc(&s.name).map(|n| {
            let abi = if matches!(s.name.as_str(), "wsprintfA" | "wsprintfW") {
                Abi::Cdecl
            } else {
                Abi::Stdcall
            };
            (abi, n)
        }),
        "wininet.dll" => wininet::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "winmm.dll" => winmm::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "gdi32.dll" => gdi32::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "msvcrt.dll" => msvcrt::argc(&s.name).map(|n| (Abi::Cdecl, n)),
        "comctl32.dll" => shell::comctl_argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "comdlg32.dll" => shell::comdlg_argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "shell32.dll" => shell::shell_argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "shlwapi.dll" => shlwapi::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "version.dll" => version::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "ws2_32.dll" | "wsock32.dll" => wsock::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "imm32.dll" => imm32::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "ole32.dll" => ole32::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        "oleaut32.dll" => oleaut32::argc(&s.name).map(|n| (Abi::Stdcall, n)),
        _ => None,
    }
}

pub(crate) fn invoke(m: &mut Machine, s: &Symbol, args: &[u32]) -> Result<Action> {
    if s.dll == "gdi32.dll" && s.name.starts_with("AddFontResource") && args[0] != 0 {
        let name = m.memory.string(args[0], s.name.ends_with('W'))?;
        let path = m.vfs.resolve(&name);
        if m.vfs.request_if_deferred(&path) {
            return Ok(Action::Wait);
        }
        m.vfs.materialize(&path)?;
    }
    if (s.dll == "kernel32.dll"
        && matches!(
            s.name.as_str(),
            "CreateFileA"
                | "CreateFileW"
                | "OpenFile"
                | "_lopen"
                | "GetFileAttributesExA"
                | "GetFileAttributesExW"
        ))
        || (s.dll == "winmm.dll" && s.name == "mmioOpenA" && args[0] != 0)
    {
        let path = if s.name.ends_with('W') {
            m.memory.string(args[0], true)?
        } else {
            crate::win::ansi(m, args[0])?
        };
        let metadata = s.name.starts_with("GetFileAttributesEx");
        let resolved = m.vfs.resolve(&path);
        let stream = matches!(s.name.as_str(), "CreateFileA" | "CreateFileW")
            && args[1] == 0x8000_0000
            && args[4] == 3
            && m.vfs.can_stream(&resolved);
        if !stream && (!metadata || m.vfs.file_size(&resolved).is_none()) {
            if m.vfs.request_if_deferred(&path) {
                return Ok(Action::Wait);
            }
            if metadata {
                m.vfs.materialize(&resolved)?;
            }
        }
    }
    if s.dll == "kernel32.dll"
        && matches!(
            s.name.as_str(),
            "ReadFile" | "_lread" | "_hread" | "CreateFileMappingA" | "CreateFileMappingW"
        )
    {
        if let Some(crate::vfs::Handle::File {
            path,
            offset,
            readable: true,
            ..
        }) = m.handles.table.get(&args[0])
        {
            if m.vfs.can_stream(path) {
                if s.name.starts_with("CreateFileMapping") {
                    // Mapping needs a stable backing store.
                    if m.vfs.request_if_deferred(path) {
                        return Ok(Action::Wait);
                    }
                } else if s.name != "ReadFile" || args[4] == 0 {
                    let remaining = m
                        .vfs
                        .file_size(path)
                        .unwrap()
                        .saturating_sub((*offset).into());
                    let count = remaining.min(args[2].into()) as u32;
                    if count != 0 {
                        m.memory.check_write(args[1], count as usize)?;
                        if m.vfs.request_read(path, *offset, count) {
                            return Ok(Action::Wait);
                        }
                    }
                }
            }
        }
    }
    if crate::dx::gl::argc(&s.dll, &s.name).is_some() {
        return crate::dx::gl::invoke(m, &s.name, args).map(Action::Return);
    }
    match s.dll.as_str() {
        "avifil32.dll" => {
            let refs = &mut m.win.mmio.avi_refs;
            *refs = match s.name.as_str() {
                "AVIFileInit" => refs.saturating_add(1),
                "AVIFileExit" => refs.saturating_sub(1),
                _ => return Err(format!("unimplemented AVIFIL32 call {}", s.name)),
            };
            Ok(Action::Return(0))
        }
        "advapi32.dll" => advapi32::invoke(m, &s.name, args).map(Action::Return),
        "d3d9.dll" | "d3d8.dll" | "ddraw.dll" | "dinput8.dll" | "dsound.dll" => {
            crate::dx::dispatch(m, &s.name, args)
        }
        "kernel32.dll"
            if s.name == "ExitThread" && m.sched.active_tid != crate::thread::MAIN_TID =>
        {
            Ok(Action::ExitThread(args[0]))
        }
        "kernel32.dll" if s.name == "TerminateThread" => {
            let tid = if args[0] == 0xffff_fffe {
                m.sched.active_tid
            } else if let Some(&crate::vfs::Handle::Thread(id)) = m.handles.table.get(&args[0]) {
                id
            } else {
                return crate::win::fail(m, 6, 0).map(Action::Return);
            };
            if tid == m.sched.active_tid {
                return Ok(Action::ExitThread(args[1]));
            }
            let Some(thread) = m.sched.threads.get(&tid) else {
                return crate::win::fail(m, 6, 0).map(Action::Return);
            };
            if thread.exited.is_none() {
                m.finish_thread(tid, args[1]);
            }
            Ok(Action::Return(1))
        }
        "kernel32.dll" if s.name == "EnterCriticalSection" => {
            let ptr = args[0];
            if m.acquire_critical_section(ptr, m.sched.active_tid, false)? {
                Ok(Action::Return(0))
            } else {
                // Win2000 LockCount includes each queued waiter exactly once.
                let count = m.memory.read_u32(ptr + 4)?;
                m.memory.write_u32(ptr + 4, count.wrapping_add(1))?;
                Ok(Action::WaitCriticalSection(ptr))
            }
        }
        "kernel32.dll" if s.name == "RaiseException" => Ok(Action::Raise),
        "kernel32.dll" if s.name == "RtlUnwind" => Ok(Action::Unwind),
        "kernel32.dll" if s.name == "Sleep" && !m.sched.threads.is_empty() && args[0] > 0 => {
            Ok(Action::Block {
                handles: vec![],
                msg_queue: false,
                wait_all: false,
                timeout_ms: args[0],
            })
        }
        "kernel32.dll" if s.name == "EnumSystemLocalesA" => {
            let proc_addr = args[0];
            if proc_addr == 0 {
                return crate::win::fail(m, 87, 0).map(Action::Return);
            }
            let buf = m.heap.alloc(&mut m.memory, 16, true)?;
            if buf == 0 {
                return crate::win::fail(m, 8, 0).map(Action::Return);
            }
            m.memory.write(buf, b"00000409\0")?;
            Ok(Action::Invoke {
                addr: proc_addr,
                args: vec![buf],
                abi: Abi::Stdcall,
                finish: |m, call, _| {
                    if let Some(&p) = call.args.first() {
                        m.heap.free(p);
                    }
                    Ok(crate::bridge::InvokeOutcome::Done(1))
                },
            })
        }
        "kernel32.dll"
            if matches!(
                s.name.as_str(),
                "LoadLibraryA" | "LoadLibraryW" | "LoadLibraryExA" | "LoadLibraryExW"
            ) =>
        {
            if args[0] == 0 {
                return crate::win::fail(m, 87, 0).map(Action::Return);
            }
            let raw = if s.name.ends_with('W') {
                m.memory.string(args[0], true)?
            } else {
                crate::win::ansi(m, args[0])?
            };
            crate::loader::load_library(m, &raw)
        }
        "kernel32.dll" if s.name == "WaitForSingleObject" => {
            if !m.handles.table.contains_key(&args[0]) {
                return crate::win::fail(m, 6, u32::MAX).map(Action::Return);
            }
            Ok(Action::Block {
                handles: vec![args[0]],
                msg_queue: false,
                wait_all: false,
                timeout_ms: args[1],
            })
        }
        "kernel32.dll" if s.name == "WaitForMultipleObjects" => {
            let count = args[0] as usize;
            if count == 0 || count > 64 {
                return crate::win::fail(m, 87, u32::MAX).map(Action::Return);
            }
            let mut handles = Vec::with_capacity(count);
            for i in 0..count {
                let h = m.memory.read_u32(args[1] + i as u32 * 4)?;
                if !m.handles.table.contains_key(&h) {
                    return crate::win::fail(m, 6, u32::MAX).map(Action::Return);
                }
                handles.push(h);
            }
            Ok(Action::Block {
                handles,
                msg_queue: false,
                wait_all: args[2] != 0,
                timeout_ms: args[3],
            })
        }
        "ntdll.dll" => ntdll::invoke(m, &s.name, args).map(Action::Return),
        "kernel32.dll" if s.name.contains("Profile") && win2k::profile::argc(&s.name).is_some() => {
            win2k::profile::dispatch(m, &s.name, args)
        }
        "kernel32.dll" => kernel32::invoke(m, &s.name, args).map(Action::Return),
        "user32.dll" => user32::invoke(m, &s.name, args),
        "wininet.dll" => wininet::invoke(m, &s.name, args),
        "winmm.dll" if s.name.starts_with("midiOut") => winmm::midi::invoke(m, &s.name, args),
        "winmm.dll" => winmm::invoke(m, &s.name, args).map(Action::Return),
        "gdi32.dll"
            if matches!(
                s.name.as_str(),
                "EnumFontFamiliesExA" | "EnumFontFamiliesExW"
            ) =>
        {
            gdi32::enum_family(m, &s.name, args)
        }
        "gdi32.dll" => gdi32::invoke(m, &s.name, args).map(Action::Return),
        "msvcrt.dll" => msvcrt::invoke(m, &s.name, args),
        "comctl32.dll" => shell::comctl_invoke(m, &s.name, args).map(Action::Return),
        "comdlg32.dll" => shell::comdlg_invoke(m, &s.name, args).map(Action::Return),
        "shell32.dll" => shell::shell_invoke(m, &s.name, args).map(Action::Return),
        "shlwapi.dll" => shlwapi::invoke(m, &s.name, args).map(Action::Return),
        "version.dll" => version::invoke(m, &s.name, args).map(Action::Return),
        "ws2_32.dll" | "wsock32.dll" => wsock::invoke(m, &s.name, args).map(Action::Return),
        "imm32.dll" => imm32::invoke(m, &s.name, args).map(Action::Return),
        "ole32.dll" => ole32::invoke(m, &s.name, args),
        "oleaut32.dll" => oleaut32::invoke(m, &s.name, args).map(Action::Return),
        _ => Err(format!("unimplemented API {}!{}", s.dll, s.name)),
    }
}
