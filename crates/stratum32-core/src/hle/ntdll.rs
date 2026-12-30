//! i386 user-mode Native API. Nt* and Zw* share the same guest-side ABI.
//! All handles, pointers, clocks and page protections belong to the guest.
use crate::{
    alloc::{page_access, NO_ACCESS},
    memory::{align, Memory, EXEC, KUSER_SHARED_DATA, PAGE, READ},
    runtime::PEB,
    thread::MAIN_TID,
    vfs::Handle,
    Machine, Result,
};

const SUCCESS: u32 = 0;
const PENDING: u32 = 0x103;
const INVALID_INFO_CLASS: u32 = 0xc000_0003;
const INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const ACCESS_VIOLATION: u32 = 0xc000_0005;
const INVALID_HANDLE: u32 = 0xc000_0008;
const INVALID_PARAMETER: u32 = 0xc000_000d;
const NO_MEMORY: u32 = 0xc000_0017;
const CONFLICTING_ADDRESSES: u32 = 0xc000_0018;
const NOT_COMMITTED: u32 = 0xc000_002d;
const INVALID_PAGE_PROTECTION: u32 = 0xc000_0045;
const MEMORY_NOT_ALLOCATED: u32 = 0xc000_00a0;
const CURRENT_PROCESS: u32 = u32::MAX;
const CURRENT_THREAD: u32 = u32::MAX - 1;

fn service(name: &str) -> Option<&str> {
    name.strip_prefix("Nt").or_else(|| name.strip_prefix("Zw"))
}

pub(super) fn argc(name: &str) -> Option<u32> {
    Some(match name {
        "RtlGetLastWin32Error" => 0,
        "RtlSetLastWin32Error" | "RtlGetVersion" => 1,
        "RtlAllocateHeap" | "RtlFreeHeap" | "RtlSizeHeap" => 3,
        "RtlReAllocateHeap" => 4,
        _ => match service(name)? {
            "Close" | "QuerySystemTime" => 1,
            "QueryPerformanceCounter" => 2,
            "FreeVirtualMemory" | "QuerySystemInformation" => 4,
            "QueryInformationProcess" | "QueryInformationThread" | "ProtectVirtualMemory" => 5,
            "AllocateVirtualMemory" | "QueryVirtualMemory" => 6,
            _ => return None,
        },
    })
}

pub(super) fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<u32> {
    match name {
        "RtlGetLastWin32Error" => m.memory.read_u32(m.cpu.fs_base + 0x34),
        "RtlSetLastWin32Error" => {
            m.memory.write_u32(m.cpu.fs_base + 0x34, a[0])?;
            Ok(0)
        }
        "RtlAllocateHeap" | "RtlFreeHeap" | "RtlReAllocateHeap" | "RtlSizeHeap" => {
            if a[0] != m.heap_handle && !m.win.heaps.contains(&a[0]) {
                return Ok(if name == "RtlSizeHeap" { u32::MAX } else { 0 });
            }
            let zero = a[1] & 8 != 0;
            match name {
                "RtlAllocateHeap" => m.heap.alloc(&mut m.memory, a[2], zero),
                "RtlFreeHeap" => Ok((a[2] == 0 || m.heap.free(a[2])) as u32),
                "RtlReAllocateHeap" => {
                    m.heap
                        .realloc(&mut m.memory, a[2], a[3], zero, a[1] & 16 != 0)
                }
                _ => Ok(m.heap.size(a[2]).unwrap_or(u32::MAX)),
            }
        }
        // Native system calls report invalid user buffers via NTSTATUS,
        // without disturbing the calling thread's Win32 LastError.
        "RtlGetVersion" => {
            match m.memory.read_u32(a[0]) {
                Ok(276 | 284) => Ok(super::win2k::invoke(m, "GetVersionExW", a)
                    .map_or(ACCESS_VIOLATION, |_| SUCCESS)),
                Ok(_) => Ok(INVALID_PARAMETER),
                Err(_) => Ok(ACCESS_VIOLATION),
            }
        }
        _ => {
            let Some(op) = service(name).filter(|_| argc(name).is_some()) else {
                return Err(format!("unimplemented API ntdll.dll!{name}"));
            };
            Ok(native(m, op, a).unwrap_or(ACCESS_VIOLATION))
        }
    }
}

fn native(m: &mut Machine, op: &str, a: &[u32]) -> Result<u32> {
    match op {
        "Close" => Ok(if super::kernel32::close_handle(m, a[0]) {
            SUCCESS
        } else {
            INVALID_HANDLE
        }),
        "QuerySystemTime" => {
            let time = 132223104000000000u64.wrapping_add(m.clock_us.wrapping_mul(10));
            m.memory.write(a[0], &time.to_le_bytes())?;
            Ok(SUCCESS)
        }
        "QueryPerformanceCounter" => {
            // Probe both outputs before writing either one.
            m.memory.bytes_mut(a[0], 8)?;
            if a[1] != 0 {
                m.memory.write(a[1], &1_000_000u64.to_le_bytes())?;
            }
            m.memory.write(a[0], &m.clock_us.to_le_bytes())?;
            Ok(SUCCESS)
        }
        "QuerySystemInformation" => {
            if a[0] != 0 {
                return Ok(INVALID_INFO_CLASS);
            }
            // SYSTEM_BASIC_INFORMATION, NT5 x86. Keep the 15.625 ms tick
            // consistent with KUSER_SHARED_DATA and the CPU count with GetSystemInfo.
            let pages = m.memory.size() / PAGE;
            let info = [
                0,
                156_250,
                PAGE,
                pages,
                0,
                pages - 1,
                0x10000,
                0x10000,
                0x7ffe_ffff,
                1,
                1,
            ];
            query(&mut m.memory, &a[1..], &info, true)
        }
        "QueryInformationThread" => {
            if a[1] != 0 {
                return Ok(INVALID_INFO_CLASS);
            }
            let (tid, teb, status) = if a[0] == CURRENT_THREAD {
                let tid = if m.sched.active_tid == MAIN_TID {
                    m.win.main_tid
                } else {
                    m.sched.active_tid
                };
                (tid, m.cpu.fs_base, PENDING)
            } else {
                let Some(&Handle::Thread(tid)) = m.handles.table.get(&a[0]) else {
                    return Ok(INVALID_HANDLE);
                };
                let Some(thread) = m.sched.threads.get(&tid) else {
                    return Ok(INVALID_HANDLE);
                };
                (
                    tid,
                    if thread.exited.is_some() {
                        0
                    } else {
                        thread.teb
                    },
                    thread.exited.unwrap_or(PENDING),
                )
            };
            let local_id = if a[0] == CURRENT_THREAD {
                m.sched.active_tid
            } else {
                tid
            };
            let relative = m.sched.priorities.get(&local_id).map_or(0, |p| p.relative);
            let priority = (8 + relative).clamp(1, 15) as u32;
            // THREAD_BASIC_INFORMATION: ExitStatus, TebBaseAddress, CLIENT_ID,
            // affinity, dynamic priority and base priority.
            query(
                &mut m.memory,
                &a[2..],
                &[status, teb, m.win.pid, tid, 1, priority, priority],
                true,
            )
        }
        _ if a[0] != CURRENT_PROCESS => Ok(INVALID_HANDLE),
        "QueryInformationProcess" => match a[1] {
            // PROCESS_BASIC_INFORMATION: no parent PID tracked.
            0 => query(
                &mut m.memory,
                &a[2..],
                &[PENDING, PEB, 1, 8, m.win.pid, 0],
                true,
            ),
            7 => query(&mut m.memory, &a[2..], &[0], true), // ProcessDebugPort
            _ => Ok(INVALID_INFO_CLASS),
        },
        "QueryVirtualMemory" => {
            if a[2] != 0 {
                return Ok(INVALID_INFO_CLASS);
            }
            let Some(info) = basic_info(m, a[1]) else {
                return Ok(INVALID_PARAMETER);
            };
            query(&mut m.memory, &a[3..], &info, false)
        }
        _ => change_memory(m, op, a),
    }
}

// Buffer, byte count and optional PULONG/PSIZE_T ReturnLength are all 32-bit.
fn query(mem: &mut Memory, out: &[u32], words: &[u32], exact: bool) -> Result<u32> {
    let size = words.len() * 4;
    if out[2] != 0 {
        mem.bytes_mut(out[2], 4)?;
    }
    if (out[1] as usize) < size || (exact && out[1] as usize != size) {
        if out[2] != 0 {
            mem.write_u32(out[2], size as u32)?;
        }
        return Ok(INFO_LENGTH_MISMATCH);
    }
    write_words(mem, out[0], words)?;
    if out[2] != 0 {
        mem.write_u32(out[2], size as u32)?;
    }
    Ok(SUCCESS)
}

pub(super) fn write_words(mem: &mut Memory, addr: u32, words: &[u32]) -> Result<()> {
    let output = mem.bytes_mut(addr, words.len() * 4)?;
    for (dst, word) in output.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *dst = word.to_le_bytes();
    }
    Ok(())
}

fn change_memory(m: &mut Machine, op: &str, a: &[u32]) -> Result<u32> {
    let size_ptr = if op == "AllocateVirtualMemory" {
        a[3]
    } else {
        a[2]
    };
    let addr = m.memory.read_u32(a[1])?;
    let size = m.memory.read_u32(size_ptr)?;
    // Validate input/output slots before changing the reservation table.
    m.memory.bytes_mut(a[1], 4)?;
    m.memory.bytes_mut(size_ptr, 4)?;
    let mut base = addr & !(PAGE - 1);
    let len = if size == 0 && op == "FreeVirtualMemory" {
        let Some(len) = m.virtual_mem.size(addr) else {
            return Ok(MEMORY_NOT_ALLOCATED);
        };
        len
    } else {
        let Some(end) = addr.checked_add(size).and_then(|end| align(end, PAGE).ok()) else {
            return Ok(INVALID_PARAMETER);
        };
        if size == 0 {
            return Ok(INVALID_PARAMETER);
        }
        end - base
    };
    match op {
        "AllocateVirtualMemory" => {
            if a[2] != 0 || !matches!(a[4], 0x1000 | 0x2000 | 0x3000) {
                return Ok(INVALID_PARAMETER);
            }
            if page_access(a[5]).is_none() {
                return Ok(INVALID_PAGE_PROTECTION);
            }
            if addr != 0 && base == 0 {
                return Ok(CONFLICTING_ADDRESSES);
            }
            base = m
                .virtual_mem
                .virtual_alloc(&mut m.memory, base, len, a[4], a[5])?;
            if base == 0 {
                return Ok(if addr == 0 {
                    NO_MEMORY
                } else {
                    CONFLICTING_ADDRESSES
                });
            }
        }
        "FreeVirtualMemory" => {
            if !matches!(a[3], 0x4000 | 0x8000) || (a[3] == 0x8000 && size != 0) {
                return Ok(INVALID_PARAMETER);
            }
            if [a[1], size_ptr]
                .iter()
                .any(|&p| p < base + len && p + 4 > base)
            {
                return Ok(ACCESS_VIOLATION);
            }
            if !m.virtual_mem.virtual_free(
                &mut m.memory,
                base,
                if size == 0 { 0 } else { len },
                a[3],
            )? {
                return Ok(MEMORY_NOT_ALLOCATED);
            }
        }
        "ProtectVirtualMemory" => {
            let Some(flags) = page_access(a[3]) else {
                return Ok(INVALID_PAGE_PROTECTION);
            };
            let Some(old) = committed_protection(m, base, len) else {
                return Ok(NOT_COMMITTED);
            };
            // Write results before revoking write access to any of these slots.
            m.memory.write_u32(a[4], old)?;
            m.memory.write_u32(a[1], base)?;
            m.memory.write_u32(size_ptr, len)?;
            m.memory.protect(base, len, flags)?;
            return Ok(SUCCESS);
        }
        _ => unreachable!(),
    }
    m.memory.write_u32(a[1], base)?;
    m.memory.write_u32(size_ptr, len)?;
    Ok(SUCCESS)
}

fn protection(flags: u8) -> u32 {
    match flags {
        0 | NO_ACCESS => 1,
        READ => 2,
        EXEC => 0x10,
        _ if flags == READ | EXEC => 0x20,
        _ if flags & EXEC != 0 => 0x40,
        _ => 4,
    }
}

// The primary image is mapped read/write before section protections are
// applied. DLLs and mapped file views are backed by virtual reservations.
fn allocation_at(m: &Machine, page: u32, flags: u8) -> Option<(u32, u32)> {
    if flags != 0 && (m.base..m.heap_handle).contains(&page) {
        Some((m.base, 4))
    } else {
        m.virtual_mem.reservation(page)
    }
}

/// Reject unmapped pages, reserved pages and spans crossing private allocations.
pub(super) fn committed_protection(m: &Machine, base: u32, len: u32) -> Option<u32> {
    let end = base.checked_add(len)?;
    if end > m.memory.size() {
        return None;
    }
    let flags = m.memory.page_flags(base)?;
    let allocation = allocation_at(m, base, flags);
    for p in (base..end).step_by(PAGE as usize) {
        let access = m.memory.page_flags(p)?;
        if access == 0 || allocation_at(m, p, access) != allocation {
            return None;
        }
    }
    Some(protection(flags))
}

/// MEMORY_BASIC_INFORMATION (x86), shared with kernel32!VirtualQuery.
pub(super) fn basic_info(m: &Machine, addr: u32) -> Option<[u32; 7]> {
    let base = addr & !(PAGE - 1);
    if m.memory.is_builtin_header(base) {
        return Some([base, base, 2, PAGE, 0x1000, 2, 0x1000000]); // MEM_IMAGE
    }
    if base == KUSER_SHARED_DATA {
        return Some([base, base, 2, PAGE, 0x1000, 2, 0x20000]);
    }
    let flags = m.memory.page_flags(base)?;
    let allocation = allocation_at(m, base, flags);
    let mut end = base + PAGE;
    while m.memory.page_flags(end) == Some(flags) && allocation_at(m, end, flags) == allocation {
        end += PAGE;
    }
    let len = end - base;
    let prot = protection(flags);
    let (start, initial) = match allocation {
        Some(info) => info,
        None if flags == 0 => return Some([base, 0, 0, len, 0x10000, 0, 0]), // MEM_FREE
        None => (base, prot),
    };
    let (state, current) = if flags != 0 {
        (0x1000, prot)
    } else {
        (0x2000, 0)
    };
    let kind = if start == m.base || m.win.loader.by_base(start).is_some() {
        0x0100_0000 // MEM_IMAGE
    } else if m.win.mappings.contains_key(&start) {
        0x40000 // MEM_MAPPED
    } else {
        0x20000 // MEM_PRIVATE
    };
    Some([base, start, initial, len, state, current, kind])
}
