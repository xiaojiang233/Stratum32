use super::*;
mod dx;
mod gl;
mod gui;
mod gui2;
mod internet;
mod m2;
mod ntdll;
mod stage34;
mod win2k;
#[cfg(not(target_arch = "wasm32"))]
mod winsock;

#[test]
fn critical_section_blocks_competing_threads_until_the_final_leave() {
    use crate::thread::MAIN_TID;
    let mut m = machine();
    let start = m.cpu.eip;
    let cs = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    call(&mut m, "InitializeCriticalSection", &[cs]);
    call(&mut m, "EnterCriticalSection", &[cs]);
    assert_eq!(call(&mut m, "TryEnterCriticalSection", &[cs]), 1);
    let tid = m.spawn_thread(0, start, 0).unwrap();
    assert!(m.switch_to_runnable().unwrap());
    assert_eq!(m.sched.active_tid, tid);
    assert_eq!(call(&mut m, "TryEnterCriticalSection", &[cs]), 0);
    assert_eq!(m.memory.read_u32(cs + 4).unwrap(), 1);

    // A contended enter must leave the worker suspended inside the thunk.
    let sp = m.cpu.regs[ESP];
    m.cpu.push(&mut m.memory, cs).unwrap();
    m.cpu.push(&mut m.memory, 0x5678).unwrap();
    m.cpu.eip = m
        .imports
        .bind("kernel32.dll", "EnterCriticalSection")
        .unwrap();
    m.step().unwrap();
    assert_eq!(m.sched.active_tid, MAIN_TID);
    assert_eq!(m.memory.read_u32(cs + 4).unwrap(), 2);
    call(&mut m, "LeaveCriticalSection", &[cs]);
    assert!(!m.switch_to_runnable().unwrap());
    assert_eq!(m.memory.read_u32(cs + 12).unwrap(), MAIN_TID);
    call(&mut m, "LeaveCriticalSection", &[cs]);
    assert!(m.switch_to_runnable().unwrap());
    assert_eq!(m.sched.active_tid, tid);
    assert_eq!(m.cpu.eip, 0x5678);
    assert_eq!(m.cpu.regs[ESP], sp);
    assert_eq!(m.memory.read_u32(cs + 12).unwrap(), tid);
    assert_eq!(m.memory.read_u32(cs + 8).unwrap(), 1);
    assert_eq!(m.memory.read_u32(cs + 4).unwrap(), 0);
    call(&mut m, "LeaveCriticalSection", &[cs]);
    assert_eq!(m.memory.read_u32(cs + 4).unwrap(), u32::MAX);
    assert_eq!(m.memory.read_u32(cs + 12).unwrap(), 0);
}

#[test]
fn waking_another_thread_preserves_running_quantum() {
    use crate::thread::{WaitKind, MAIN_TID, PREEMPT_STEPS, WAIT_TIMEOUT};
    let mut m = machine();
    let tid = m.spawn_thread(0, m.cpu.eip, 0).unwrap();
    m.block_current(
        Call {
            label: "WaitForSingleObject".into(),
            args: Vec::new(),
            ret: m.cpu.eip,
            next_sp: m.cpu.regs[ESP],
        },
        WaitKind::Objects {
            handles: Vec::new(),
            msg_queue: false,
            wait_all: false,
            deadline_us: Some(m.clock_us + 10),
        },
    );
    assert!(m.switch_to_runnable().unwrap());
    assert_eq!(m.sched.active_tid, tid);
    m.sched.slice_steps = PREEMPT_STEPS - 1;
    m.clock_us += 10;
    m.wake_threads().unwrap();
    assert_eq!(m.sched.active_tid, tid);
    assert_eq!(m.sched.slice_steps, PREEMPT_STEPS - 1);
    m.maybe_preempt().unwrap();
    assert_eq!(m.sched.active_tid, MAIN_TID);
    assert_eq!(m.cpu.regs[EAX], WAIT_TIMEOUT);
}

#[test]
fn software_exception_searches_chain_and_applies_guest_context() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // First handler continues search, second sets CONTEXT.Eax and continues execution.
    m.memory
        .write(
            p,
            &[
                0xb8, 1, 0, 0, 0, 0xc3, 0x8b, 0x44, 0x24, 12, 0xc7, 0x80, 176, 0, 0, 0, 42, 0, 0,
                0, 0x31, 0xc0, 0xc3,
            ],
        )
        .unwrap();
    let sp = m.cpu.regs[ESP] - 16;
    m.cpu.regs[ESP] = sp;
    m.memory.write_u32(crate::runtime::TEB, sp).unwrap();
    for (i, v) in [sp + 8, p, u32::MAX, p + 6].into_iter().enumerate() {
        m.memory.write_u32(sp + 4 * i as u32, v).unwrap();
    }
    for arg in [0, 0, 0, 0x1234, 0x401000] {
        m.cpu.push(&mut m.memory, arg).unwrap();
    }
    m.cpu.eip = m.imports.bind("kernel32.dll", "RaiseException").unwrap();
    for _ in 0..12 {
        m.step().unwrap();
        if m.cpu.eip == 0x401000 {
            break;
        }
    }
    assert_eq!(
        (m.cpu.eip, m.cpu.regs[ESP], m.cpu.regs[EAX]),
        (0x401000, sp, 42)
    );
}

#[test]
fn cp932_tls_and_deferred_file_resume_with_original_stack() {
    let mut m = machine();
    let p = 0x16000;
    m.memory.write(p, &[0x93, 0x8c, 0x95, 0xfb, 0]).unwrap();
    assert_eq!(
        call(
            &mut m,
            "MultiByteToWideChar",
            &[932, 0, p, u32::MAX, p + 32, 8]
        ),
        3
    );
    assert_eq!(m.memory.string(p + 32, true).unwrap(), "東方");
    assert_eq!(
        call(
            &mut m,
            "WideCharToMultiByte",
            &[932, 0, p + 32, u32::MAX, p + 48, 8, 0, 0]
        ),
        5
    );
    assert_eq!(
        m.memory.bytes(p, 5).unwrap(),
        m.memory.bytes(p + 48, 5).unwrap()
    );
    let slot = call(&mut m, "TlsAlloc", &[]);
    assert_eq!(call(&mut m, "TlsSetValue", &[slot, 123]), 1);
    assert_eq!(call(&mut m, "TlsGetValue", &[slot]), 123);
    assert_eq!(call(&mut m, "TlsFree", &[slot]), 1);
    m.vfs.cwd = "C:/game".into();
    m.vfs.defer("C:/game/東方");
    let sp = m.cpu.regs[ESP];
    for v in [0, 0, 3, 0, 0, 0x80000000, p, 0x401000] {
        m.cpu.push(&mut m.memory, v).unwrap();
    }
    m.cpu.eip = m.imports.bind("kernel32.dll", "CreateFileA").unwrap();
    assert_eq!(m.step().unwrap(), State::Yield(Yield::Message));
    assert_eq!(m.vfs.request(), Some("c:/game/東方"));
    m.vfs.mount("C:/GAME/東方", vec![42]);
    m.step().unwrap();
    assert_eq!(m.cpu.regs[ESP], sp);
    assert_ne!(m.cpu.regs[EAX], u32::MAX);
}

#[test]
fn integer_crt_ops_and_cache_revalidation() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    fn op(m: &mut Machine, p: u32, bytes: &[u8], a: u32, b: u32, d: u32) -> (u32, u32) {
        m.memory.write(p, bytes).unwrap();
        m.cpu.eip = p;
        m.cpu.regs[..3].copy_from_slice(&[a, b, d]);
        m.step().unwrap();
        (m.cpu.regs[0], m.cpu.regs[2])
    }
    assert_eq!(op(&mut m, p, &[0x0f, 0xa2], 1, 0, 0).1 & (1 << 23), 1 << 23);
    assert_eq!(
        op(&mut m, p, &[0x0f, 0xa4, 0xc8, 4], 0x80000002, 0x90000000, 0).0,
        0x29
    );
    assert_eq!(
        op(&mut m, p, &[0x0f, 0xac, 0xc8, 4], 32, 9, 0).0,
        0x90000002
    );
    assert_eq!(op(&mut m, p, &[0xf7, 0xf1], 1, 2, 1), (0x80000000, 1));
    assert_eq!(
        op(&mut m, p, &[0xf7, 0xf9], (-17i32) as u32, 5, u32::MAX),
        ((-3i32) as u32, (-2i32) as u32)
    );
    assert_eq!(
        op(&mut m, p, &[0xf7, 0xe9], u32::MAX, 2, 0),
        (u32::MAX - 1, u32::MAX)
    );
    assert_eq!(op(&mut m, p, &[0x66, 0xf7, 0xe1], 0xffff, 2, 0), (65534, 1));
    op(&mut m, p, &[0x9e], 0x4500, 0, 0);
    assert_eq!(op(&mut m, p, &[0x9f], 0, 0, 0).0, 0x4700);
    op(&mut m, p, &[0xd0, 0xc5], 0, 0x8000, 0);
    assert_eq!(m.cpu.regs[1], 0x100);
    assert_eq!(m.cpu.eflags & 0x801, 0x801);
    m.cpu.regs[3] = p;
    m.memory.write_u8(p + 32, 42).unwrap();
    assert_eq!(op(&mut m, p, &[0xd7], 0x11220020, 0, 0).0, 0x1122002a);
}
use crate::{runtime::PEB, Config, State};

fn machine() -> Machine {
    Machine::load(
        include_bytes!("../../../../web/public/hello.exe"),
        Config {
            memory_size: 8 << 20,
            path: r"C:\游戏\hello.exe".into(),
            args: "one".into(),
            ..Config::default()
        },
    )
    .unwrap()
}

// Exercise the actual guest stack and thunk path for every kernel call.
fn call(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    let sp = m.cpu.regs[ESP];
    for &arg in args.iter().rev() {
        m.cpu.push(&mut m.memory, arg).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x1234).unwrap();
    m.cpu.eip = m.imports.bind("KERNEL32.dll", name).unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu.eip, 0x1234);
    assert_eq!(m.cpu.regs[ESP], sp);
    m.cpu.regs[EAX]
}

#[test]
fn nested_callbacks_restore_every_register_and_check_stack_cleanup() {
    let mut m = machine();
    let addr = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // mov eax,[esp+4] / inc eax / ret 4 or ret
    m.memory
        .write(
            addr,
            &[
                0x8b, 0x44, 0x24, 4, 0x40, 0xc2, 4, 0, 0x8b, 0x44, 0x24, 4, 0xc3,
            ],
        )
        .unwrap();
    let before = m.cpu.snapshot();
    m.call_guest(addr, &[41], Abi::Stdcall).unwrap();
    m.step().unwrap();
    let outer = m.cpu.snapshot();
    m.call_guest(addr + 8, &[17], Abi::Cdecl).unwrap();
    assert_eq!(m.run_slice(8).unwrap(), State::CallbackReturned(17));
    assert_eq!(m.cpu.snapshot(), outer);
    assert_eq!(m.run_slice(8).unwrap(), State::CallbackReturned(42));
    assert_eq!(m.cpu.snapshot(), before);
    m.call_guest(addr + 8, &[0], Abi::Stdcall).unwrap();
    assert!(m.run_slice(8).unwrap_err().contains("ESP="));
    assert_eq!(m.cpu.snapshot(), before);
    assert!(m.call_guest(0, &[], Abi::Stdcall).is_err());
    m.cpu.regs[ESP] = m.memory.size() - crate::runtime::STACK_SIZE;
    assert!(m.call_guest(addr, &[1], Abi::Stdcall).is_err());
}

#[test]
fn cdecl_leaves_arguments_on_stack() {
    let mut m = machine();
    let sp = m.cpu.regs[ESP];
    m.cpu.push(&mut m.memory, 0x402000).unwrap();
    m.cpu.push(&mut m.memory, 0x1234).unwrap();
    m.cpu.eip = m.imports.bind("msvcrt.dll", "puts").unwrap();
    m.step().unwrap();
    assert_eq!(m.cpu.regs[ESP], sp - 4);
    assert_eq!(m.cpu.eip, 0x1234);
    assert_eq!(
        m.drain_output(),
        vec![Output::Stdout(b"Hello from Stratum32!\r\n\n".to_vec())]
    );
}

#[test]
fn command_line_module_lookup_and_clock() {
    let mut m = machine();
    for (name, wide) in [("GetCommandLineA", false), ("GetCommandLineW", true)] {
        let addr = call(&mut m, name, &[]);
        assert_eq!(
            m.memory.string(addr, wide).unwrap(),
            "\"C:\\游戏\\hello.exe\" one"
        );
    }
    assert_eq!(call(&mut m, "GetModuleHandleW", &[0]), m.base);
    let p = 0x16000;
    m.memory.write(p, b"Kernel32\0").unwrap();
    let dll = call(&mut m, "GetModuleHandleA", &[p]);
    m.memory.write(p, b"GetTickCount\0").unwrap();
    let proc = call(&mut m, "GetProcAddress", &[dll, p]);
    assert_eq!(
        proc,
        m.imports.bind("kernel32.dll", "GetTickCount").unwrap()
    );
    m.memory.write(p, b"MissingOptionalExport\0").unwrap();
    assert_eq!(call(&mut m, "GetProcAddress", &[dll, p]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 127);
    assert!(m
        .imports
        .find("kernel32.dll", "MissingOptionalExport")
        .is_none());
    call(&mut m, "Sleep", &[50]);
    assert_eq!(m.state(), State::Yield(crate::Yield::Sleep(50)));
    assert_eq!(call(&mut m, "GetTickCount", &[]), 50);
    assert_eq!(call(&mut m, "QueryPerformanceCounter", &[p]), 1);
    assert!(m.memory.read_u32(p).unwrap() >= 50000);
    call(&mut m, "SetLastError", &[42]);
    assert_eq!(call(&mut m, "GetLastError", &[]), 42);
}

#[test]
fn heap_realloc_and_virtual_memory() {
    let mut m = machine();
    let heap = call(&mut m, "GetProcessHeap", &[]);
    assert_eq!(heap, m.memory.read_u32(PEB + 0x18).unwrap());
    let p = call(&mut m, "HeapAlloc", &[heap, 8, 8]);
    let q = call(&mut m, "HeapAlloc", &[heap, 0, 16]);
    m.memory.write_u32(p, 1234).unwrap();
    let r = call(&mut m, "HeapReAlloc", &[heap, 8, p, 128]);
    assert_ne!(r, p);
    assert_eq!(m.memory.read_u32(r).unwrap(), 1234);
    assert_eq!(m.memory.read_u32(r + 8).unwrap(), 0);
    assert_eq!(call(&mut m, "HeapFree", &[heap, 0, p]), 0);
    for ptr in [q, r] {
        assert_eq!(call(&mut m, "HeapFree", &[heap, 0, ptr]), 1);
    }
    let v = call(&mut m, "VirtualAlloc", &[0, 4096, 0x2000, 4]);
    assert_ne!(v, 0);
    assert!(m.memory.read_u8(v).is_err());
    assert_eq!(call(&mut m, "VirtualAlloc", &[v, 4096, 0x1000, 4]), v);
    m.memory.write_u8(v, 42).unwrap();
    assert_eq!(call(&mut m, "VirtualFree", &[v, 0, 0x8000]), 1);
    assert!(m.memory.read_u8(v).is_err());
}

#[test]
fn file_handles_share_content_and_check_access() {
    let mut m = machine();
    m.vfs.cwd = "C:".into();
    m.vfs.mount(r"C:\Game\Data\test.txt", b"hello".to_vec());
    let p = 0x16000;
    m.memory.write(p, b"game/./data//TEST.txt\0").unwrap();
    let file = call(&mut m, "CreateFileA", &[p, 0xc0000000, 0, 0, 3, 0, 0]);
    assert_ne!(file, u32::MAX);
    assert_eq!(call(&mut m, "SetFilePointer", &[file, 1, 0, 0]), 1);
    assert_eq!(call(&mut m, "ReadFile", &[file, p, 8, p + 16, 0]), 1);
    assert_eq!(m.memory.bytes(p, 4).unwrap(), b"ello");
    assert_eq!(m.memory.read_u32(p + 16).unwrap(), 4);
    assert_eq!(call(&mut m, "WriteFile", &[file, p, 4, p + 16, 0]), 1);
    assert_eq!(m.vfs.get("game/data/test.txt").unwrap(), b"helloello");
    assert_eq!(call(&mut m, "CloseHandle", &[file]), 1);
    assert_eq!(call(&mut m, "CloseHandle", &[file]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 6);
    let wide: Vec<u8> = "C:\\GAME\\data\\test.txt\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    m.memory.write(p, &wide).unwrap();
    let file = call(&mut m, "CreateFileW", &[p, 0x80000000, 0, 0, 3, 0, 0]);
    assert_ne!(file, u32::MAX);
    assert_eq!(call(&mut m, "WriteFile", &[file, p, 4, p + 64, 0]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 5);
}

#[test]
fn guest_memory_setting_controls_real_allocations_and_status() {
    assert_eq!(crate::guest_memory_size(false, None).unwrap(), 64 << 20);
    assert_eq!(crate::guest_memory_size(true, None).unwrap(), 512 << 20);
    for mib in [0, 63, 1025, u32::MAX] {
        assert!(crate::guest_memory_size(true, Some(mib)).is_err());
    }
    assert_eq!(
        crate::guest_memory_size(false, Some(1024)).unwrap(),
        1024 << 20
    );
    let mut m = Machine::load(
        include_bytes!("../../../../web/public/hello.exe"),
        Config {
            memory_size: crate::GAME_MEMORY,
            ..Config::default()
        },
    )
    .unwrap();
    let p = 0x16000;
    m.memory.write_u32(p, 64).unwrap();
    assert_eq!(call(&mut m, "GlobalMemoryStatusEx", &[p]), 1);
    assert_eq!(m.memory.read_u32(p + 8).unwrap(), 512 << 20);
    let free = m.memory.read_u32(p + 16).unwrap();
    let virt = m.memory.read_u32(p + 48).unwrap();
    // Reserve without committing to keep routine tests light on the host.
    let bytes = 192 << 20;
    let ptr = call(&mut m, "VirtualAlloc", &[0, bytes, 0x2000, 4]);
    assert_ne!(ptr, 0);
    let last = ptr + bytes - 4096;
    assert_eq!(call(&mut m, "VirtualAlloc", &[last, 4096, 0x1000, 4]), last);
    m.memory.write_u32(last + 4092, 123).unwrap();
    assert_eq!(m.memory.read_u32(ptr + bytes - 4).unwrap(), 123);
    assert!(m.memory.write_u8(ptr + bytes, 1).is_err());
    call(&mut m, "GlobalMemoryStatus", &[p]);
    assert_eq!(m.memory.read_u32(p + 12).unwrap(), free - bytes);
    assert_eq!(m.memory.read_u32(p + 28).unwrap(), virt - bytes);
    assert_eq!(call(&mut m, "VirtualFree", &[ptr, 0, 0x8000]), 1);
    call(&mut m, "GlobalMemoryStatus", &[p]);
    assert_eq!(m.memory.read_u32(p + 12).unwrap(), free);
}

#[test]
fn nonlocal_seh_exit_releases_only_abandoned_frames() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // The outer host callback remains live. Simulate a guest catch transfer
    // with MOV ESP,[ESP+8] (establisher frame), JMP +0 instead of RET.
    m.memory
        .write(p, &[0x8b, 0x64, 0x24, 8, 0xeb, 0, 0x90])
        .unwrap();
    m.call_guest(p + 6, &[], Abi::Stdcall).unwrap();
    let sp = m.cpu.regs[ESP] - 8;
    m.cpu.regs[ESP] = sp;
    m.memory.write_u32(crate::runtime::TEB, sp).unwrap();
    m.memory.write_u32(sp, u32::MAX).unwrap();
    m.memory.write_u32(sp + 4, p).unwrap();
    let raise = m.imports.bind("kernel32.dll", "RaiseException").unwrap();
    let before = m.heap.available();
    for i in 0..80 {
        for arg in [0, 0, 1, 0xe06d7363, 0x401000] {
            m.cpu.push(&mut m.memory, arg).unwrap();
        }
        m.cpu.eip = raise;
        m.step().unwrap();
        assert_eq!(m.frames.len(), 2);
        if i % 2 == 0 {
            m.run_slice(2).unwrap();
        } else {
            m.step().unwrap();
            m.step().unwrap();
        }
        assert_eq!((m.cpu.eip, m.cpu.regs[ESP]), (p + 6, sp));
        assert_eq!(m.frames.len(), 1);
        assert_eq!(m.heap.available(), before);
    }
}

#[test]
fn targeted_unwind_calls_cleanups_in_order_and_preserves_target() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // Handler returns ExceptionContinueSearch, caller checks each dispatch.
    m.memory.write(p, &[0xb8, 1, 0, 0, 0, 0xc3]).unwrap();
    let sp = m.cpu.regs[ESP] - 24;
    m.cpu.regs[ESP] = sp;
    let target = sp + 16;
    let fs = m.cpu.fs_base;
    m.memory.write_u32(fs, sp).unwrap();
    for (i, v) in [sp + 8, p, target, p, u32::MAX, p].into_iter().enumerate() {
        m.memory.write_u32(sp + i as u32 * 4, v).unwrap();
    }
    let thunk = m.imports.bind("kernel32.dll", "RtlUnwind").unwrap();
    let before = m.heap.available();
    for value in [123, 0, 0x401000, target, 0x401000] {
        m.cpu.push(&mut m.memory, value).unwrap();
    }
    m.cpu.eip = thunk;
    m.step().unwrap();
    for frame in [sp, sp + 8] {
        assert_eq!(m.cpu.eip, p);
        assert_eq!(m.memory.read_u32(fs).unwrap(), frame);
        let args = m.cpu.regs[ESP] + 4;
        let record = m.memory.read_u32(args).unwrap();
        assert_eq!(m.memory.read_u32(record).unwrap(), 0xc0000027);
        assert_eq!(m.memory.read_u32(record + 4).unwrap(), 2);
        assert_eq!(m.memory.read_u32(args + 4).unwrap(), frame);
        m.run_slice(3).unwrap();
    }
    assert_eq!(m.memory.read_u32(fs).unwrap(), target);
    assert_eq!(
        (m.cpu.eip, m.cpu.regs[EAX], m.cpu.regs[ESP]),
        (0x401000, 123, sp)
    );
    assert_eq!(m.heap.available(), before);
    // The same slot can now be reused without linking to itself.
    m.memory.write_u32(fs, sp).unwrap();
    m.memory.write_u32(sp, sp).unwrap();
    for value in [0, 0, 0, target, 0x401000] {
        m.cpu.push(&mut m.memory, value).unwrap();
    }
    m.cpu.eip = thunk;
    assert!(m.step().unwrap_err().contains("unwind chain"));
    assert_eq!(m.memory.read_u32(fs).unwrap(), sp);
    assert_eq!(m.heap.available(), before);
}
