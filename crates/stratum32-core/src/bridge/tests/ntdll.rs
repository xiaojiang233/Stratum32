use super::{call, machine, Machine, EAX, ESP, PEB};
use crate::{memory::PAGE, Output};

const PROCESS: u32 = u32::MAX;
const THREAD: u32 = u32::MAX - 1;
const BUF: u32 = 0x16000;
const AV: u32 = 0xc000_0005;

fn nt(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    let sp = m.cpu.regs[ESP];
    for &arg in args.iter().rev() {
        m.cpu.push(&mut m.memory, arg).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x401000).unwrap();
    m.cpu.eip = m.imports.bind("NTDLL.dll", name).unwrap();
    m.step().unwrap();
    assert_eq!((m.cpu.regs[ESP], m.cpu.eip), (sp, 0x401000), "{name}");
    m.cpu.regs[EAX]
}

fn words<const N: usize>(m: &Machine, at: u32) -> [u32; N] {
    std::array::from_fn(|i| m.memory.read_u32(at + i as u32 * 4).unwrap())
}

#[test]
fn lookup_process_and_thread_info_and_close() {
    let mut m = machine();
    m.memory.write(BUF, b"NTDLL\0").unwrap();
    let module = call(&mut m, "GetModuleHandleA", &[BUF]);
    assert_ne!(module, 0);
    let name = "NtQueryInformationProcess";
    m.memory.write(BUF, b"NtQueryInformationProcess\0").unwrap();
    let proc = call(&mut m, "GetProcAddress", &[module, BUF]);
    assert_ne!(proc, 0);
    assert_eq!(Some(proc), m.imports.find("ntdll.dll", name));
    assert!(!crate::api_supported(
        "ntdll.dll",
        "QueryInformationProcess"
    ));
    assert!(!crate::api_supported("ntdll.dll", "ZwRtlGetVersion"));

    let len = BUF + 32;
    m.trace = true;
    nt(&mut m, "RtlSetLastWin32Error", &[123]);
    assert_eq!(nt(&mut m, name, &[PROCESS, 0, BUF, 0, len]), 0xc000_0004);
    assert_eq!(m.memory.read_u32(len).unwrap(), 24);
    assert_eq!(nt(&mut m, name, &[PROCESS, 0, BUF, 24, len]), 0);
    assert_eq!(words(&m, BUF), [0x103, PEB, 1, 8, m.win.pid, 0]);
    assert_eq!(nt(&mut m, name, &[PROCESS, 99, BUF, 24, len]), 0xc000_0003);
    assert_eq!(nt(&mut m, name, &[0, 0, BUF, 24, len]), 0xc000_0008);
    assert_eq!(nt(&mut m, name, &[PROCESS, 0, BUF, 24, 1]), AV);
    assert_eq!(nt(&mut m, name, &[PROCESS, 0, u32::MAX, 24, len]), AV);
    let q = "ZwQueryInformationThread";
    assert_eq!(nt(&mut m, q, &[THREAD, 0, BUF, 28, len]), 0);
    assert_eq!(
        words(&m, BUF),
        [0x103, m.cpu.fs_base, m.win.pid, m.win.main_tid, 1, 8, 8]
    );
    assert_eq!(m.memory.read_u32(len).unwrap(), 28);
    let worker = call(&mut m, "CreateThread", &[0, 0, 0x401000, 0, 0, len]);
    let tid = m.memory.read_u32(len).unwrap();
    assert_eq!(nt(&mut m, q, &[worker, 0, BUF, 28, 0]), 0);
    assert_eq!(
        words(&m, BUF + 4),
        [m.sched.threads[&tid].teb, m.win.pid, tid]
    );
    assert_eq!(nt(&mut m, "NtClose", &[worker]), 0);
    assert_eq!(nt(&mut m, "ZwClose", &[worker]), 0xc000_0008);
    assert_eq!(call(&mut m, "GetLastError", &[]), 123);
    assert!(m.drain_output().iter().any(|o| matches!(o, Output::Trace(t) if t.contains("ntdll.dll!ZwClose") && t.contains("0xc0000008"))));
}

#[test]
fn rtl_win32_heap_interop_version_and_time() {
    let mut m = machine();
    call(&mut m, "SetLastError", &[222]);
    let heap = call(&mut m, "GetProcessHeap", &[]);
    let p = nt(&mut m, "RtlAllocateHeap", &[heap, 8, 16]);
    assert_ne!(p, 0);
    m.memory.write_u32(p, 42).unwrap();
    let p = nt(&mut m, "RtlReAllocateHeap", &[heap, 8, p, 32]);
    assert_eq!(words(&m, p), [42, 0]);
    assert_eq!(nt(&mut m, "RtlSizeHeap", &[heap, 0, p]), 32);
    assert_eq!(call(&mut m, "HeapFree", &[heap, 0, p]), 1);
    assert_eq!(nt(&mut m, "RtlFreeHeap", &[heap, 0, p]), 0);
    m.memory.write_u32(BUF, 284).unwrap();
    assert_eq!(nt(&mut m, "RtlGetVersion", &[BUF]), 0);
    assert_eq!(words(&m, BUF), [284, 5, 0, 2195, 2]);
    assert_eq!(m.memory.read_u16(BUF + 276).unwrap(), 4);

    let time =
        |m: &Machine, p| u64::from_le_bytes(m.memory.bytes(p, 8).unwrap().try_into().unwrap());
    m.clock_us = 0x1_0000_0010;
    assert_eq!(nt(&mut m, "NtQueryPerformanceCounter", &[BUF, BUF + 8]), 0);
    assert_eq!(time(&m, BUF), 0x1_0000_0010);
    assert_eq!(time(&m, BUF + 8), 1_000_000);
    assert_eq!(nt(&mut m, "ZwQueryPerformanceCounter", &[BUF, 1]), AV);
    assert_eq!(time(&m, BUF), 0x1_0000_0010);
    assert_eq!(nt(&mut m, "NtQueryPerformanceCounter", &[BUF, 0]), 0);
    assert_eq!(nt(&mut m, "ZwQuerySystemTime", &[BUF + 8]), 0);
    assert_eq!(
        time(&m, BUF + 8),
        132223104000000000 + (time(&m, BUF) + 1) * 10
    );
    assert_eq!(nt(&mut m, "RtlGetLastWin32Error", &[]), 222);
}

#[test]
fn virtual_reserve_commit_protect_decommit_and_release() {
    let mut m = machine();
    let (size, old, mbi) = (BUF + 4, BUF + 8, BUF + 16);
    let alloc = "NtAllocateVirtualMemory";
    let free = "ZwFreeVirtualMemory";
    let protect = "NtProtectVirtualMemory";
    let query = |m: &mut Machine, ptr| {
        assert_eq!(
            nt(
                m,
                "ZwQueryVirtualMemory",
                &[PROCESS, ptr, 0, mbi, 28, mbi + 28]
            ),
            0
        );
        assert_eq!(m.memory.read_u32(mbi + 28).unwrap(), 28);
        words::<7>(m, mbi)
    };
    m.memory.write_u32(size, PAGE + 1).unwrap();
    assert_eq!(nt(&mut m, alloc, &[PROCESS, BUF, 0, size, 0x2000, 4]), 0);
    let base = m.memory.read_u32(BUF).unwrap();
    assert_eq!(words(&m, BUF), [base, PAGE * 2]);
    assert_eq!(
        query(&mut m, base + 1),
        [base, base, 4, PAGE * 2, 0x2000, 0, 0x20000]
    );
    assert_eq!(
        nt(&mut m, protect, &[PROCESS, BUF, size, 4, old]),
        0xc000_002d
    );

    m.memory.write_u32(BUF, base + PAGE + 1).unwrap();
    m.memory.write_u32(size, 4).unwrap();
    assert_eq!(nt(&mut m, alloc, &[PROCESS, BUF, 0, size, 0x1000, 1]), 0);
    assert_eq!(words(&m, BUF), [base + PAGE, PAGE]);
    assert!(m.memory.read_u32(base + PAGE).is_err());
    assert_eq!(query(&mut m, base)[3], PAGE);
    let noaccess = [base + PAGE, base, 4, PAGE, 0x1000, 1, 0x20000];
    assert_eq!(query(&mut m, base + PAGE), noaccess);
    assert_eq!(call(&mut m, "VirtualQuery", &[base + PAGE, mbi, 28]), 28);
    assert_eq!(words(&m, mbi), noaccess);
    let generation = m.memory.code_gen();
    assert_eq!(nt(&mut m, protect, &[PROCESS, BUF, size, 0x40, old]), 0);
    assert_ne!(generation, m.memory.code_gen());
    assert_eq!(m.memory.read_u32(old).unwrap(), 1);
    m.memory.write_u32(base + PAGE, 123).unwrap();
    assert_eq!(nt(&mut m, free, &[PROCESS, BUF, size, 0x4000]), 0);
    assert_eq!(query(&mut m, base)[3], 2 * PAGE);
    assert_eq!(nt(&mut m, alloc, &[PROCESS, BUF, 0, size, 0x1000, 4]), 0);
    assert_eq!(m.memory.read_u32(base + PAGE).unwrap(), 0);
    assert_eq!(nt(&mut m, free, &[PROCESS, BUF, size, 0x8000]), 0xc000_000d);
    m.memory.write_u32(BUF, base).unwrap();
    m.memory.write_u32(size, 0).unwrap();
    assert_eq!(nt(&mut m, free, &[PROCESS, BUF, size, 0x8000]), 0);
    assert_eq!(words(&m, BUF), [base, 2 * PAGE]);
    assert_eq!(query(&mut m, base)[4], 0x10000);
    assert!(m.memory.read_u8(base + PAGE).is_err());
}

#[test]
fn protect_rejects_bad_outputs_overflow_and_cross_reservation_spans() {
    let mut m = machine();
    let first = call(&mut m, "VirtualAlloc", &[0, PAGE, 0x3000, 4]);
    let next = call(&mut m, "VirtualAlloc", &[0, PAGE, 0x3000, 4]);
    assert_eq!(first + PAGE, next);
    let (size, old) = (BUF + 4, BUF + 8);
    let protect = "ZwProtectVirtualMemory";
    m.memory.write_u32(BUF, next - 1).unwrap();
    m.memory.write_u32(size, 2).unwrap();
    assert_eq!(
        nt(&mut m, protect, &[PROCESS, BUF, size, 2, old]),
        0xc000_002d
    );
    m.memory.write_u32(size, u32::MAX).unwrap();
    assert_eq!(
        nt(&mut m, protect, &[PROCESS, BUF, size, 2, old]),
        0xc000_000d
    );
    m.memory.write_u32(size, 1).unwrap();
    assert_eq!(nt(&mut m, protect, &[PROCESS, BUF, size, 2, 1]), AV);
    m.memory.write_u8(next - 1, 1).unwrap();
    assert_eq!(words(&m, BUF), [next - 1, 1, 0]);
    assert_eq!(nt(&mut m, protect, &[PROCESS, BUF, size, 2, old]), 0);
    assert_eq!(words(&m, BUF), [first, PAGE, 4]);
    assert!(m.memory.write_u8(first, 1).is_err());
    m.memory.write_u8(next, 1).unwrap();
}

#[test]
fn system_information_and_image_protection_roundtrip() {
    let mut m = machine();
    let pages = m.memory.size() / PAGE;
    assert_eq!(
        nt(&mut m, "NtQuerySystemInformation", &[0, BUF, 44, BUF + 44]),
        0
    );
    assert_eq!(
        words(&m, BUF + 8),
        [
            PAGE,
            pages,
            0,
            pages - 1,
            0x10000,
            0x10000,
            0x7ffe_ffff,
            1,
            1,
            44
        ]
    );
    let shared = crate::memory::KUSER_SHARED_DATA;
    assert_eq!(
        nt(
            &mut m,
            "ZwQueryVirtualMemory",
            &[PROCESS, shared + 4, 0, BUF, 28, 0]
        ),
        0
    );
    assert_eq!(
        words(&m, BUF),
        [shared, shared, 2, PAGE, 0x1000, 2, 0x20000]
    );
    assert_eq!(
        nt(&mut m, "NtQuerySystemInformation", &[0, shared, 44, 0]),
        AV
    );

    // Pages mapped outside VirtualAlloc can also transition through NOACCESS.
    let image = m.base;
    let code = m.entry;
    assert_eq!(
        nt(
            &mut m,
            "NtQueryVirtualMemory",
            &[PROCESS, code, 0, BUF, 28, 0]
        ),
        0
    );
    assert_eq!(m.memory.read_u32(BUF + 4).unwrap(), image);
    assert_eq!(m.memory.read_u32(BUF + 24).unwrap(), 0x0100_0000);
    let map = call(&mut m, "CreateFileMappingA", &[u32::MAX, 0, 4, 0, 64, 0]);
    let view = call(&mut m, "MapViewOfFile", &[map, 2, 0, 0, 64]);
    assert_ne!(view, 0);
    assert_eq!(call(&mut m, "VirtualQuery", &[view, BUF, 28]), 28);
    assert_eq!(m.memory.read_u32(BUF + 24).unwrap(), 0x40000);
    let old = BUF + 8;
    assert_eq!(call(&mut m, "VirtualProtect", &[image, PAGE, 1, old]), 1);
    assert!(m.memory.read_u32(image).is_err());
    m.memory.write_u32(BUF, image).unwrap();
    m.memory.write_u32(BUF + 4, PAGE).unwrap();
    assert_eq!(
        nt(
            &mut m,
            "NtProtectVirtualMemory",
            &[PROCESS, BUF, BUF + 4, 2, old]
        ),
        0
    );
    assert_eq!(m.memory.read_u32(old).unwrap(), 1);
    assert_eq!(m.memory.read_u16(image).unwrap(), 0x5a4d);
}

#[test]
fn thread_priority_tracks_real_and_pseudo_handles_independently() {
    let mut m = machine();
    let worker = call(&mut m, "CreateThread", &[0, 0, 0x401000, 0, 0, 0]);
    assert_eq!(call(&mut m, "GetThreadPriority", &[THREAD]), 0);
    assert_eq!(call(&mut m, "SetThreadPriority", &[worker, u32::MAX]), 1);
    assert_eq!(call(&mut m, "SetThreadPriority", &[THREAD, 2]), 1);
    assert_eq!(call(&mut m, "GetThreadPriority", &[worker]), u32::MAX);
    assert_eq!(call(&mut m, "GetThreadPriority", &[THREAD]), 2);
    assert_eq!(call(&mut m, "SetThreadPriorityBoost", &[THREAD, 1]), 1);
    assert_eq!(call(&mut m, "GetThreadPriorityBoost", &[THREAD, BUF]), 1);
    assert_eq!(m.memory.read_u32(BUF).unwrap(), 1);
    assert_eq!(call(&mut m, "GetThreadPriorityBoost", &[worker, BUF]), 1);
    assert_eq!(m.memory.read_u32(BUF).unwrap(), 0);
    assert_eq!(
        nt(&mut m, "NtQueryInformationThread", &[worker, 0, BUF, 28, 0]),
        0
    );
    assert_eq!(words(&m, BUF + 20), [7, 7]);
    assert_eq!(call(&mut m, "SetThreadPriority", &[worker, 888]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 87);
    assert_eq!(call(&mut m, "CloseHandle", &[worker]), 1);
    assert_eq!(call(&mut m, "GetThreadPriority", &[worker]), 0x7fff_ffff);
    assert_eq!(call(&mut m, "GetLastError", &[]), 6);
}

#[test]
fn terminate_thread_signals_handles_and_preserves_the_exit_code() {
    let mut m = machine();
    let worker = call(&mut m, "CreateThread", &[0, 0, 0x401000, 0, 4, BUF]);
    assert_ne!(worker, 0);
    assert_eq!(call(&mut m, "WaitForSingleObject", &[worker, 0]), 258);
    assert_eq!(call(&mut m, "TerminateThread", &[worker, 77]), 1);
    assert_eq!(call(&mut m, "WaitForSingleObject", &[worker, 0]), 0);
    assert_eq!(call(&mut m, "TerminateThread", &[worker, 99]), 1);
    assert_eq!(call(&mut m, "GetExitCodeThread", &[worker, BUF]), 1);
    assert_eq!(m.memory.read_u32(BUF).unwrap(), 77);
    assert!(!m.switch_to_runnable().unwrap());
    assert_eq!(call(&mut m, "CloseHandle", &[worker]), 1);
    assert_eq!(call(&mut m, "TerminateThread", &[worker, 0]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 6);
}

#[test]
fn terminate_current_worker_cannot_resume_its_caller() {
    let mut m = machine();
    let worker = call(&mut m, "CreateThread", &[0, 0, 0x401000, 0, 0, BUF]);
    assert!(m.switch_to_runnable().unwrap());
    for arg in [42, THREAD, 0xdeadbeef] {
        m.cpu.push(&mut m.memory, arg).unwrap();
    }
    m.cpu.eip = m.imports.bind("kernel32.dll", "TerminateThread").unwrap();
    m.step().unwrap();
    assert_eq!(m.sched.active_tid, crate::thread::MAIN_TID);
    assert_eq!(m.cpu.eip, 0x1234);
    assert_eq!(call(&mut m, "GetExitCodeThread", &[worker, BUF]), 1);
    assert_eq!(m.memory.read_u32(BUF).unwrap(), 42);
}

#[test]
fn suspend_count_controls_scheduling_and_preserves_context() {
    use crate::thread::MAIN_TID;
    let mut m = machine();
    let worker = call(&mut m, "CreateThread", &[0, 0, 0x401000, 42, 4, BUF]);
    let tid = m.memory.read_u32(BUF).unwrap();
    assert!(!m.switch_to_runnable().unwrap());
    assert_eq!(call(&mut m, "SuspendThread", &[worker]), 1);
    assert_eq!(call(&mut m, "ResumeThread", &[worker]), 2);
    assert!(!m.has_runnable_worker());
    assert_eq!(call(&mut m, "ResumeThread", &[worker]), 1);
    assert_eq!(call(&mut m, "ResumeThread", &[worker]), 0);
    assert!(m.switch_to_runnable().unwrap());
    assert_eq!((m.sched.active_tid, m.cpu.eip), (tid, 0x401000));
    assert_eq!(call(&mut m, "SuspendThread", &[THREAD]), 0);
    assert!(m.sched.active_blocked());
    assert!(m.switch_to_runnable().unwrap());
    assert_eq!(m.sched.active_tid, MAIN_TID);
    assert!(!m.switch_to_runnable().unwrap());
    assert_eq!(call(&mut m, "ResumeThread", &[worker]), 1);
    assert!(m.switch_to_runnable().unwrap());
    assert_eq!((m.sched.active_tid, m.cpu.eip), (tid, 0x1234));
    assert_eq!(call(&mut m, "ResumeThread", &[0]), u32::MAX);
    assert_eq!(call(&mut m, "GetLastError", &[]), 6);
    assert_eq!(call(&mut m, "GetExitCodeThread", &[worker, BUF]), 1);
    assert_eq!(m.memory.read_u32(BUF).unwrap(), 259);
    m.cpu.push(&mut m.memory, 42).unwrap();
    m.cpu.push(&mut m.memory, 0xdeadbeef).unwrap();
    m.cpu.eip = m.imports.bind("kernel32.dll", "ExitThread").unwrap();
    m.step().unwrap();
    assert_eq!(m.sched.active_tid, MAIN_TID);
    assert_eq!(call(&mut m, "GetExitCodeThread", &[worker, BUF]), 1);
    assert_eq!(m.memory.read_u32(BUF).unwrap(), 42);
    assert!(!m.switch_to_runnable().unwrap());
}

#[test]
fn duplicate_current_thread_has_independent_lifetime_and_shared_priority() {
    let mut m = machine();
    let args = [PROCESS, THREAD, PROCESS, BUF, 0, 0, 2];
    assert_eq!(call(&mut m, "DuplicateHandle", &args), 1);
    let first = m.memory.read_u32(BUF).unwrap();
    assert_ne!(first, THREAD);
    assert_eq!(call(&mut m, "SetThreadPriority", &[first, 1]), 1);
    assert_eq!(call(&mut m, "GetThreadPriority", &[THREAD]), 1);
    assert_eq!(
        call(
            &mut m,
            "DuplicateHandle",
            &[PROCESS, first, PROCESS, BUF, 0, 0, 3]
        ),
        1
    );
    let second = m.memory.read_u32(BUF).unwrap();
    assert_ne!(first, second);
    assert_eq!(call(&mut m, "CloseHandle", &[first]), 0);
    assert_eq!(call(&mut m, "GetThreadPriority", &[second]), 1);
    assert_eq!(call(&mut m, "CloseHandle", &[second]), 1);
    assert_eq!(call(&mut m, "GetThreadPriority", &[THREAD]), 1);
}
