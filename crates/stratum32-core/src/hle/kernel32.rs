use crate::{
    bridge::Symbol,
    runtime::{CMD_A, CMD_W},
    vfs::Handle,
    Machine, Output, Result, State,
};

const INVALID: u32 = u32::MAX;

pub(super) fn argc(name: &str) -> Option<u32> {
    Some(match name {
        "GetCommandLineA" | "GetCommandLineW" | "GetProcessHeap" | "GetLastError"
        | "GetTickCount" => 0,
        "GetModuleHandleA"
        | "GetModuleHandleW"
        | "GetStdHandle"
        | "CloseHandle"
        | "SetLastError"
        | "ExitProcess"
        | "QueryPerformanceCounter"
        | "QueryPerformanceFrequency"
        | "Sleep" => 1,
        "GetProcAddress" | "GetFileSizeEx" => 2,
        "VirtualFree" | "HeapAlloc" | "HeapFree" => 3,
        "VirtualAlloc" | "HeapReAlloc" | "SetFilePointer" => 4,
        "WriteFile" | "ReadFile" | "SetFilePointerEx" => 5,
        "CreateFileA" | "CreateFileW" | "DuplicateHandle" => 7,
        _ => return crate::win::argc(name),
    })
}

fn fail(m: &mut Machine, error: u32, result: u32) -> Result<u32> {
    m.memory.write_u32(m.cpu.fs_base + 0x34, error)?;
    Ok(result)
}

pub(super) fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<u32> {
    let wide = name.ends_with('W');
    match name {
        "GetCommandLineA" => Ok(CMD_A),
        "GetCommandLineW" => Ok(CMD_W),
        "GetModuleHandleA" | "GetModuleHandleW" => {
            if a[0] == 0 {
                return Ok(m.base);
            }
            let path = m.memory.string(a[0], wide)?;
            let mut module = path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
            if m.path
                .rsplit(['\\', '/'])
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(&module))
            {
                return Ok(m.base);
            }
            if !module.contains('.') {
                module.push_str(".dll");
            }
            // Imported symbols can reserve a thunk before the guest DLL is loaded.
            // Once bound, its real base must win over the synthetic module handle.
            if let Some(md) = m.win.loader.by_name(&module) {
                return Ok(md.base);
            }
            match m.imports.module(&module) {
                Some(handle) => {
                    if super::is_builtin_dll(&module.to_ascii_lowercase()) {
                        m.memory.expose_builtin(handle);
                    }
                    Ok(handle)
                }
                None => fail(m, 126, 0),
            }
        }
        "GetProcAddress" => {
            let proc_name = if a[1] <= 65535 {
                format!("#{}", a[1])
            } else {
                m.memory.string(a[1], false)?
            };
            if m.win.loader.by_base(a[0]).is_some() {
                return match crate::loader::resolve_proc(m, a[0], &proc_name, 0)? {
                    Some(addr) => Ok(addr),
                    None => fail(m, 127, 0),
                };
            }
            let Some((dll, _)) = m.imports.modules.iter().find(|(_, handle)| *handle == a[0])
            else {
                return fail(m, 126, 0);
            };
            let dll = dll.clone();
            if super::signature(&Symbol {
                dll: dll.clone(),
                name: proc_name.clone(),
            })
            .is_none()
            {
                // APIs introduced after Windows 2000 SP4 (XP/2003/Vista) genuinely return
                // ERROR_PROC_NOT_FOUND so callers (e.g. CRT/depends) take their NT 5.0 fallback.
                if dll.eq_ignore_ascii_case("kernel32.dll")
                    && matches!(
                        proc_name.as_str(),
                        "FlsAlloc"
                            | "FlsFree"
                            | "FlsGetValue"
                            | "FlsSetValue"
                            | "EncodePointer"
                            | "DecodePointer"
                            | "GetTickCount64"
                            | "GetSystemTimes"
                            | "IsWow64Process"
                            | "InitializeCriticalSectionEx"
                            | "InitializeSListHead"
                            | "SetThreadStackGuarantee"
                            | "QueryFullProcessImageNameA"
                            | "QueryFullProcessImageNameW"
                            | "GetLocaleInfoEx"
                            | "LCMapStringEx"
                            | "CompareStringEx"
                            | "CreateActCtxA"
                            | "CreateActCtxW"
                            | "ActivateActCtx"
                            | "DeactivateActCtx"
                            | "ReleaseActCtx"
                            | "FindActCtxSectionStringA"
                            | "FindActCtxSectionStringW"
                            | "QueryActCtxW"
                            | "GetCurrentActCtx"
                            | "IsThreadAFiber"
                            | "AddVectoredExceptionHandler"
                            | "RemoveVectoredExceptionHandler"
                            | "GetModuleHandleExA"
                            | "GetModuleHandleExW"
                            | "SetDllDirectoryA"
                            | "SetDllDirectoryW"
                            | "HeapSetInformation"
                            | "GetNativeSystemInfo"
                            | "GetProductInfo"
                            | "LocaleNameToLCID"
                            | "LCIDToLocaleName"
                            | "GetUserDefaultLocaleName"
                            | "GetSystemDefaultLocaleName"
                            | "InitOnceExecuteOnce"
                            | "GetFileInformationByHandleEx"
                            | "SetFileInformationByHandle"
                            | "GetDynamicTimeZoneInformation"
                            | "GetThreadUILanguage"
                            | "GetCurrentProcessorNumber"
                            | "GetLogicalProcessorInformation"
                            | "InitializeConditionVariable"
                            | "SleepConditionVariableCS"
                            | "WakeConditionVariable"
                            | "WakeAllConditionVariable"
                            | "VerifyVersionInfoA"
                            | "VerifyVersionInfoW"
                            | "GetSystemWow64DirectoryA"
                            | "GetSystemWow64DirectoryW"
                            | "Wow64DisableWow64FsRedirection"
                            | "Wow64RevertWow64FsRedirection"
                            | "SetDefaultDllDirectories"
                            | "AddDllDirectory"
                            | "RemoveDllDirectory"
                            | "GetSystemTimePreciseAsFileTime"
                            | "SetThreadDescription"
                            | "GetThreadDescription"
                            | "SetSearchPathMode"
                    )
                    || (dll.eq_ignore_ascii_case("shell32.dll")
                        && proc_name == "SetCurrentProcessExplicitAppUserModelID")
                    || (dll.eq_ignore_ascii_case("ws2_32.dll")
                        && matches!(
                            proc_name.as_str(),
                            "getaddrinfo"
                                | "freeaddrinfo"
                                | "getnameinfo"
                                | "GetAddrInfoW"
                                | "FreeAddrInfoW"
                                | "GetNameInfoW"
                                | "inet_ntop"
                                | "inet_pton"
                                | "InetNtopW"
                                | "InetPtonW"
                        ))
                {
                    if m.trace {
                        m.output.push(Output::Trace(format!(
                            "GetProcAddress({dll}!{proc_name}) -> NULL (absent on Win2000 SP4)"
                        )));
                    }
                    return fail(m, 127, 0);
                }
                // An optional lookup must not stop execution or return a
                // thunk without a signature. Static calls remain strict.
                if m.trace {
                    m.output.push(Output::Trace(format!(
                        "GetProcAddress({dll}!{proc_name}) -> NULL (unimplemented export)"
                    )));
                }
                return fail(m, 127, 0);
            }
            m.imports.bind(&dll, &proc_name)
        }
        "GetProcessHeap" => Ok(m.heap_handle),
        "HeapAlloc" | "HeapFree" | "HeapReAlloc" => {
            if a[0] != m.heap_handle && !m.win.heaps.contains(&a[0]) {
                return fail(m, 6, 0);
            }
            let zero = a[1] & 8 != 0;
            let result = match name {
                "HeapAlloc" => m.heap.alloc(&mut m.memory, a[2], zero)?,
                "HeapFree" => m.heap.free(a[2]) as u32,
                _ => m
                    .heap
                    .realloc(&mut m.memory, a[2], a[3], zero, a[1] & 16 != 0)?,
            };
            if result == 0 {
                fail(m, 8, 0)
            } else {
                Ok(result)
            }
        }
        "VirtualAlloc" => {
            let ptr = m
                .virtual_mem
                .virtual_alloc(&mut m.memory, a[0], a[1], a[2], a[3])?;
            if ptr == 0 {
                fail(m, 487, 0)
            } else {
                Ok(ptr)
            }
        }
        "VirtualFree" => {
            if m.virtual_mem
                .virtual_free(&mut m.memory, a[0], a[1], a[2])?
            {
                Ok(1)
            } else {
                fail(m, 487, 0)
            }
        }
        "GetStdHandle" => match a[0] as i32 {
            -10 => Ok(4),
            -11 => Ok(8),
            -12 => Ok(12),
            _ => fail(m, 87, INVALID),
        },
        "DuplicateHandle" => {
            // Only duplicate objects with shared identity. Copying a file
            // cursor or event by value would give the two handles different state.
            let local = |h: u32| {
                h == u32::MAX
                    || matches!(m.handles.table.get(&h), Some(Handle::Process(pid)) if *pid == m.win.pid)
            };
            if !local(a[0]) || !local(a[2]) {
                return fail(m, 6, 0);
            }
            if a[6] & !3 != 0 {
                return fail(m, 87, 0);
            }
            let source = match a[1] {
                u32::MAX => Handle::Process(m.win.pid),
                0xffff_fffe => {
                    m.ensure_main_thread();
                    Handle::Thread(m.sched.active_tid)
                }
                h => match m.handles.table.get(&h) {
                    Some(Handle::Thread(t)) => Handle::Thread(*t),
                    Some(Handle::Process(p)) => Handle::Process(*p),
                    Some(Handle::Mutex(k)) => Handle::Mutex(k.clone()),
                    Some(Handle::Semaphore(k)) => Handle::Semaphore(k.clone()),
                    Some(_) => return fail(m, 50, 0),
                    None => return fail(m, 6, 0),
                },
            };
            if a[6] & 1 != 0 {
                close_handle(m, a[1]);
            }
            if m.memory.check_write(a[3], 4).is_err() {
                return fail(m, 998, 0);
            }
            let handle = m.handles.insert(source);
            m.memory.write_u32(a[3], handle)?;
            Ok(1)
        }
        "CloseHandle" => {
            if close_handle(m, a[0]) {
                Ok(1)
            } else {
                fail(m, 6, 0)
            }
        }
        "CreateFileA" | "CreateFileW" => open(m, a, wide),
        "ReadFile" | "WriteFile" => transfer(m, a, name == "WriteFile"),
        "SetFilePointer" | "SetFilePointerEx" => seek(m, a, name == "SetFilePointerEx"),
        "GetFileSizeEx" => {
            let Some(Handle::File { path, .. }) = m.handles.table.get(&a[0]) else {
                return fail(m, 6, 0);
            };
            let Some(len) = m.vfs.file_size(path) else {
                return fail(m, 6, 0);
            };
            if a[1] == 0 || m.memory.write(a[1], &len.to_le_bytes()).is_err() {
                return fail(m, 998, 0);
            }
            Ok(1)
        }
        "GetLastError" => m.memory.read_u32(m.cpu.fs_base + 0x34),
        "SetLastError" => {
            m.memory.write_u32(m.cpu.fs_base + 0x34, a[0])?;
            Ok(0)
        }
        "ExitProcess" => {
            m.state = State::Exited(a[0]);
            Ok(0)
        }
        "QueryPerformanceCounter" | "QueryPerformanceFrequency" => {
            let value = if name == "QueryPerformanceCounter" {
                m.clock_us
            } else {
                1_000_000
            };
            m.memory.write(a[0], &value.to_le_bytes())?;
            Ok(1)
        }
        "GetTickCount" => Ok((m.clock_us / 1000) as u32),
        "Sleep" => {
            m.clock_us += a[0] as u64 * 1000;
            m.state = State::Yield(crate::Yield::Sleep(a[0]));
            Ok(0)
        }
        _ => crate::win::invoke(m, name, a),
    }
}

pub(super) fn close_handle(m: &mut Machine, h: u32) -> bool {
    let Some(handle) = m.handles.table.remove(&h) else {
        return false;
    };
    if let Handle::File {
        path,
        writable: true,
        ..
    } = handle
    {
        m.vfs.changed.insert(path);
    }
    true
}

fn open(m: &mut Machine, a: &[u32], wide: bool) -> Result<u32> {
    let path = m.vfs.resolve(&if wide {
        m.memory.string(a[0], true)?
    } else {
        crate::win::ansi(m, a[0])?
    });
    m.vfs.materialize(&path)?;
    if m.trace {
        m.output.push(Output::Trace(format!("VFS open {path}")));
    }
    let exists = m.vfs.exists(&path);
    let writable = a[1] & 0x4000_0000 != 0;
    let readable = a[1] & 0x8000_0000 != 0;
    match a[4] {
        1 if exists => return fail(m, 80, INVALID),
        3 | 5 if !exists => return fail(m, 2, INVALID),
        5 if !writable => return fail(m, 5, INVALID),
        1 | 2 | 5 => {
            if m.vfs.write_overlay(&path, vec![]).is_err() {
                return fail(m, 112, INVALID);
            }
        }
        3 | 4 => {
            if !exists && m.vfs.write_overlay(&path, vec![]).is_err() {
                return fail(m, 112, INVALID);
            }
        }
        _ => return fail(m, 87, INVALID),
    }
    if matches!(a[4], 2 | 4) {
        m.memory
            .write_u32(m.cpu.fs_base + 0x34, if exists { 183 } else { 0 })?;
    }
    Ok(m.handles.insert(Handle::File {
        path,
        offset: 0,
        readable,
        writable,
    }))
}

fn seek(m: &mut Machine, a: &[u32], extended: bool) -> Result<u32> {
    let failed = if extended { 0 } else { INVALID };
    let Some(Handle::File { path, offset, .. }) = m.handles.table.get_mut(&a[0]) else {
        return fail(m, 6, failed);
    };
    let base = match *a.last().unwrap() {
        0 => 0,
        1 => i64::from(*offset),
        2 => {
            let Some(size) = m.vfs.file_size(path) else {
                return fail(m, 6, failed);
            };
            size as i64
        }
        _ => return fail(m, 87, failed),
    };
    // LARGE_INTEGER is passed by value as two DWORDs in SetFilePointerEx.
    let delta = if extended || a[2] != 0 {
        let high = if extended {
            a[2]
        } else {
            m.memory.read_u32(a[2])?
        };
        ((high as i64) << 32) | i64::from(a[1])
    } else {
        a[1] as i32 as i64
    };
    let Some(pos) = base.checked_add(delta) else {
        return fail(m, 87, failed);
    };
    if pos < 0 {
        return fail(m, 131, failed);
    }
    let Ok(pos) = u32::try_from(pos) else {
        return fail(m, 87, failed);
    };
    if extended {
        if a[3] != 0 && m.memory.write(a[3], &u64::from(pos).to_le_bytes()).is_err() {
            return fail(m, 998, 0);
        }
    } else if a[2] != 0 {
        m.memory.write_u32(a[2], 0)?;
    }
    *offset = pos;
    Ok(if extended { 1 } else { pos })
}

fn transfer(m: &mut Machine, a: &[u32], write: bool) -> Result<u32> {
    let (handle, buf, count, out) = (a[0], a[1], a[2] as usize, a[3]);
    if a[4] != 0 {
        return Err("OVERLAPPED I/O unsupported".into());
    }
    if out != 0 {
        m.memory.write_u32(out, 0)?;
    }
    let Some(h) = m.handles.table.get_mut(&handle) else {
        return fail(m, 6, 0);
    };
    let done = match h {
        Handle::Stdin if !write => {
            let n = count.min(m.stdin.len());
            for byte in m.memory.bytes_mut(buf, n)? {
                *byte = m.stdin.pop_front().unwrap();
            }
            n
        }
        Handle::Stdout | Handle::Stderr if write => {
            let bytes = m.memory.bytes(buf, count)?.to_vec();
            m.output.push(if matches!(h, Handle::Stdout) {
                Output::Stdout(bytes)
            } else {
                Output::Stderr(bytes)
            });
            count
        }
        Handle::File {
            path,
            offset,
            readable,
            writable,
        } => {
            let pos = *offset as usize;
            let done = if write && *writable {
                let Some(_end) = pos
                    .checked_add(count)
                    .filter(|&v| v <= m.memory.size() as usize)
                else {
                    return fail(m, 112, 0);
                };
                let data = m.memory.bytes(buf, count)?.to_vec();
                if m.vfs.write_slice(path, pos, &data).is_err() {
                    return fail(m, 112, 0);
                }
                count
            } else if !write && *readable {
                let data = if count == 0 {
                    &[][..]
                } else {
                    m.vfs
                        .read_at(path, *offset)
                        .ok_or("missing VFS file data")?
                };
                let n = count.min(data.len());
                m.memory.write(buf, &data[..n])?;
                n
            } else {
                return fail(m, 5, 0);
            };
            *offset += done as u32;
            done
        }
        _ => return fail(m, 5, 0),
    };
    if out != 0 {
        m.memory.write_u32(out, done as u32)?;
    }
    Ok(1)
}
