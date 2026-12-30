use super::*;

fn call_dll(m: &mut Machine, dll: &str, name: &str, args: &[u32]) -> u32 {
    let addr = m.imports.bind(dll, name).unwrap();
    let sp = m.cpu.regs[ESP];
    for &v in args.iter().rev() {
        m.cpu.push(&mut m.memory, v).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x11223344).unwrap();
    m.cpu.eip = addr;
    for _ in 0..200 {
        m.step().unwrap();
        if m.cpu.eip == 0x11223344 || matches!(m.state(), State::Exited(_)) {
            break;
        }
    }
    if !matches!(m.state(), State::Exited(_)) {
        assert_eq!(m.cpu.eip, 0x11223344, "{dll}!{name} did not return");
        // cdecl leaves arguments on stack; stdcall cleans them.
        if dll.eq_ignore_ascii_case("msvcrt.dll") {
            m.cpu.regs[ESP] = sp;
        } else {
            assert_eq!(m.cpu.regs[ESP], sp, "{dll}!{name} stack mismatch");
        }
    }
    m.cpu.regs[EAX]
}

fn build_mini_dll(preferred_base: u32) -> Vec<u8> {
    // 0x0000..0x1000 headers, 0x1000..0x2000 .text (RWX), 0x2000..0x3000 .edata (R), 0x3000..0x4000 .reloc (R)
    let mut img = vec![0u8; 0x4000];
    let put_u16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
    let put_u32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    img[0..2].copy_from_slice(b"MZ");
    put_u32(&mut img, 0x3c, 0x80);
    img[0x80..0x84].copy_from_slice(b"PE\0\0");
    put_u16(&mut img, 0x84, 0x14c); // i386
    put_u16(&mut img, 0x86, 3); // 3 sections
    put_u16(&mut img, 0x94, 224); // OptionalHeader size
    let opt = 0x98;
    put_u16(&mut img, opt, 0x10b); // PE32
    put_u32(&mut img, opt + 16, 0x1000); // EntryPoint = DllMain
    put_u32(&mut img, opt + 28, preferred_base);
    put_u32(&mut img, opt + 56, 0x4000); // SizeOfImage
    put_u32(&mut img, opt + 60, 0x1000); // SizeOfHeaders
    put_u32(&mut img, opt + 92, 16); // NumberOfRvaAndSizes
                                     // Export Directory at 0x2000 (size 0x100)
    put_u32(&mut img, opt + 96, 0x2000);
    put_u32(&mut img, opt + 100, 0x100);
    // BaseReloc Directory at 0x3000 (size 12)
    put_u32(&mut img, opt + 96 + 5 * 8, 0x3000);
    put_u32(&mut img, opt + 96 + 5 * 8 + 4, 12);
    // Section table at opt + 224
    let mut sec = |idx: usize, name: &[u8; 8], rva: u32, raw: u32, flags: u32| {
        let o = opt + 224 + idx * 40;
        img[o..o + 8].copy_from_slice(name);
        put_u32(&mut img, o + 8, 0x1000);
        put_u32(&mut img, o + 12, rva);
        put_u32(&mut img, o + 16, 0x1000);
        put_u32(&mut img, o + 20, raw);
        put_u32(&mut img, o + 36, flags);
    };
    sec(0, b".text\0\0\0", 0x1000, 0x1000, 0xe000_0020);
    sec(1, b".edata\0\0", 0x2000, 0x2000, 0x4000_0040);
    sec(2, b".reloc\0\0", 0x3000, 0x3000, 0x4000_0040);

    // .text:
    // 0x1000 DllMain(hinst, reason, reserved):
    //   mov dword ptr [preferred_base + 0x1100], 0x55aa1234  (relocated at 0x1002!)
    //   mov eax, 1
    //   ret 12
    img[0x1000..0x1002].copy_from_slice(&[0xc7, 0x05]);
    put_u32(&mut img, 0x1002, preferred_base + 0x1100);
    put_u32(&mut img, 0x1006, 0x55aa_1234);
    img[0x100a..0x1012].copy_from_slice(&[0xb8, 1, 0, 0, 0, 0xc2, 12, 0]);
    // 0x1020 add_two(a, b) cdecl: mov eax, [esp+4]; add eax, [esp+8]; ret
    img[0x1020..0x1029].copy_from_slice(&[0x8b, 0x44, 0x24, 4, 0x03, 0x44, 0x24, 8, 0xc3]);
    // 0x1030 get_flag() cdecl: mov eax, [preferred_base + 0x1100]; ret  (relocated at 0x1031!)
    img[0x1030] = 0xa1;
    put_u32(&mut img, 0x1031, preferred_base + 0x1100);
    img[0x1035] = 0xc3;

    // .edata (0x2000): base=10, 3 functions:
    //   #10 add_two -> 0x1020
    //   #11 get_flag -> 0x1030
    //   #12 fwd_len -> forwarder "KERNEL32.lstrlenA"
    put_u32(&mut img, 0x2010, 10); // Base
    put_u32(&mut img, 0x2014, 3); // NumberOfFunctions
    put_u32(&mut img, 0x2018, 2); // NumberOfNames ("add_two", "fwd_len")
    put_u32(&mut img, 0x201c, 0x2028); // AddressOfFunctions
    put_u32(&mut img, 0x2020, 0x2034); // AddressOfNames
    put_u32(&mut img, 0x2024, 0x203c); // AddressOfNameOrdinals
    put_u32(&mut img, 0x2028, 0x1020);
    put_u32(&mut img, 0x202c, 0x1030);
    put_u32(&mut img, 0x2030, 0x2060); // forwarder string inside .edata
    put_u32(&mut img, 0x2034, 0x2040); // "add_two"
    put_u32(&mut img, 0x2038, 0x2050); // "fwd_len"
    put_u16(&mut img, 0x203c, 0);
    put_u16(&mut img, 0x203e, 2);
    img[0x2040..0x2048].copy_from_slice(b"add_two\0");
    img[0x2050..0x2058].copy_from_slice(b"fwd_len\0");
    img[0x2060..0x2072].copy_from_slice(b"KERNEL32.lstrlenA\0");

    // .reloc (0x3000): HIGHLOW entries for 0x1002 and 0x1031
    put_u32(&mut img, 0x3000, 0x1000);
    put_u32(&mut img, 0x3004, 12);
    put_u16(&mut img, 0x3008, (3 << 12) | 0x002);
    put_u16(&mut img, 0x300a, (3 << 12) | 0x031);
    img
}

#[test]
fn load_guest_dll_with_reloc_dllmain_exports_and_forwarder() {
    let mut m = machine();
    m.vfs
        .mount("C:/windows/system32/mini.dll", build_mini_dll(0x1000_0000));
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.memory.write(p, b"mini.dll\0").unwrap();
    let hmod = call_dll(&mut m, "kernel32.dll", "LoadLibraryA", &[p]);
    assert!((0x30000..0x7000_0000).contains(&hmod));
    assert_eq!(call(&mut m, "GetModuleHandleA", &[p]), hmod);
    let path_len = call(&mut m, "GetModuleFileNameA", &[hmod, p + 64, 128]);
    assert!(path_len > 0);
    assert!(m
        .memory
        .string(p + 64, false)
        .unwrap()
        .to_ascii_lowercase()
        .ends_with("mini.dll"));

    // Resolve named export, ordinal export, and forwarded export.
    m.memory.write(p + 16, b"add_two\0").unwrap();
    let fn_add = call(&mut m, "GetProcAddress", &[hmod, p + 16]);
    let fn_flag = call(&mut m, "GetProcAddress", &[hmod, 11]);
    m.memory.write(p + 32, b"fwd_len\0").unwrap();
    let fn_fwd = call(&mut m, "GetProcAddress", &[hmod, p + 32]);
    assert_ne!(fn_add, 0);
    assert_ne!(fn_flag, 0);
    assert!(fn_fwd >= THUNK_BASE);

    // Call DLL exports directly via guest callback.
    m.call_guest(fn_flag, &[], Abi::Cdecl).unwrap();
    assert_eq!(
        m.run_slice(32).unwrap(),
        State::CallbackReturned(0x55aa_1234)
    );
    m.call_guest(fn_add, &[19, 23], Abi::Cdecl).unwrap();
    assert_eq!(m.run_slice(32).unwrap(), State::CallbackReturned(42));
    assert_eq!(call_dll(&mut m, "kernel32.dll", "FreeLibrary", &[hmod]), 1);
    // Call forwarded export (resolves to kernel32.lstrlenA).
    m.memory.write(p + 200, b"Win2000\0").unwrap();
    m.call_guest(fn_fwd, &[p + 200], Abi::Stdcall).unwrap();
    assert_eq!(m.run_slice(32).unwrap(), State::CallbackReturned(7));
}

#[test]
fn msvcrt_core_format_stdio_math_initterm_and_atexit() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    let buf = call_dll(&mut m, "msvcrt.dll", "malloc", &[64]);
    assert_ne!(buf, 0);
    assert!(call_dll(&mut m, "msvcrt.dll", "_msize", &[buf]) >= 64);
    m.memory.write(buf, b"abcdef\0").unwrap();
    // Overlapping memmove forward
    assert_eq!(
        call_dll(&mut m, "msvcrt.dll", "memmove", &[buf + 2, buf, 4]),
        buf + 2
    );
    assert_eq!(m.memory.bytes(buf, 6).unwrap(), b"ababcd");

    // sprintf with int, hex, string, and double %f
    m.memory.write(p, b"%04d-%X-%s-%.2f\0").unwrap();
    m.memory.write(p + 32, b"ok\0").unwrap();
    let fbits = 3.25f64.to_bits();
    let written = call_dll(
        &mut m,
        "msvcrt.dll",
        "sprintf",
        &[
            p + 64,
            p,
            7,
            0x2a,
            p + 32,
            fbits as u32,
            (fbits >> 32) as u32,
        ],
    );
    assert_eq!(written, 15);
    assert_eq!(m.memory.string(p + 64, false).unwrap(), "0007-2A-ok-3.25");

    // sscanf
    m.memory.write(p + 100, b"0007 2A ok\0").unwrap();
    m.memory.write(p + 128, b"%d %x %s\0").unwrap();
    let matched = call_dll(
        &mut m,
        "msvcrt.dll",
        "sscanf",
        &[p + 100, p + 128, p + 200, p + 204, p + 208],
    );
    assert_eq!(matched, 3);
    assert_eq!(m.memory.read_u32(p + 200).unwrap(), 7);
    assert_eq!(m.memory.read_u32(p + 204).unwrap(), 0x2a);
    assert_eq!(m.memory.string(p + 208, false).unwrap(), "ok");

    // fopen / fwrite / fseek / ftell / fread / fclose
    m.memory.write(p + 300, b"C:\\test.bin\0").unwrap();
    m.memory.write(p + 320, b"w+b\0").unwrap();
    let fp = call_dll(&mut m, "msvcrt.dll", "fopen", &[p + 300, p + 320]);
    assert_ne!(fp, 0);
    assert_eq!(
        call_dll(&mut m, "msvcrt.dll", "fwrite", &[p + 32, 1, 2, fp]),
        2
    );
    assert_eq!(call_dll(&mut m, "msvcrt.dll", "ftell", &[fp]), 2);
    assert_eq!(call_dll(&mut m, "msvcrt.dll", "fseek", &[fp, 0, 0]), 0);
    assert_eq!(
        call_dll(&mut m, "msvcrt.dll", "fread", &[p + 340, 1, 2, fp]),
        2
    );
    assert_eq!(m.memory.bytes(p + 340, 2).unwrap(), b"ok");
    assert_eq!(call_dll(&mut m, "msvcrt.dll", "fclose", &[fp]), 0);

    // sqrt(9.0) -> ST(0) == 3.0
    let nine = 9.0f64.to_bits();
    call_dll(
        &mut m,
        "msvcrt.dll",
        "sqrt",
        &[nine as u32, (nine >> 32) as u32],
    );
    assert_eq!(m.cpu.fpu.get(0).unwrap(), 3.0);
    call_dll(&mut m, "msvcrt.dll", "free", &[buf]);

    // _initterm invokes two guest cdecl callbacks, then atexit runs on exit(7).
    let code = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    let flag = p + 500;
    // cb1: add dword [flag], 1; ret
    let mut seq1 = vec![0x83, 0x05];
    seq1.extend(flag.to_le_bytes());
    seq1.extend([1, 0xc3]);
    // cb2: add dword [flag], 10; ret
    let mut seq2 = vec![0x83, 0x05];
    seq2.extend(flag.to_le_bytes());
    seq2.extend([10, 0xc3]);
    m.memory.write(code, &seq1).unwrap();
    m.memory.write(code + 32, &seq2).unwrap();
    m.memory.write_u32(p + 512, code).unwrap();
    m.memory.write_u32(p + 516, 0).unwrap();
    m.memory.write_u32(p + 520, code + 32).unwrap();
    call_dll(&mut m, "msvcrt.dll", "_initterm", &[p + 512, p + 524]);
    assert_eq!(m.memory.read_u32(flag).unwrap(), 11);
    call_dll(&mut m, "msvcrt.dll", "atexit", &[code]);
    call_dll(&mut m, "msvcrt.dll", "exit", &[7]);
    assert_eq!(m.memory.read_u32(flag).unwrap(), 12);
    assert_eq!(m.state(), State::Exited(7));
}

#[test]
fn kernel32_win2000_ini_find_mapping_env_and_wait_all() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    // INI write/read (case-insensitive)
    m.memory.write(p, b"Video\0").unwrap();
    m.memory.write(p + 16, b"Width\0").unwrap();
    m.memory.write(p + 32, b"800\0").unwrap();
    m.memory.write(p + 48, b"C:\\app.ini\0").unwrap();
    assert_eq!(
        call(
            &mut m,
            "WritePrivateProfileStringA",
            &[p, p + 16, p + 32, p + 48]
        ),
        1
    );
    m.memory.write(p + 64, b"video\0").unwrap();
    m.memory.write(p + 80, b"width\0").unwrap();
    assert_eq!(
        call(
            &mut m,
            "GetPrivateProfileIntA",
            &[p + 64, p + 80, 640, p + 48]
        ),
        800
    );
    assert_eq!(
        call(
            &mut m,
            "GetPrivateProfileStringA",
            &[p + 64, p + 80, 0, p + 96, 32, p + 48]
        ),
        3
    );
    assert_eq!(m.memory.string(p + 96, false).unwrap(), "800");

    // Wildcard FindFirstFileA / FindNextFileA / GetFileAttributesA
    m.vfs.mount("C:/a.dat", b"123".to_vec());
    m.vfs.mount("C:/b.dat", b"4567".to_vec());
    m.memory.write(p + 160, b"C:\\*.dat\0").unwrap();
    let find = call(&mut m, "FindFirstFileA", &[p + 160, p + 200]);
    assert_ne!(find, u32::MAX);
    assert_eq!(m.memory.string(p + 244, false).unwrap(), "a.dat");
    assert_eq!(call(&mut m, "FindNextFileA", &[find, p + 200]), 1);
    assert_eq!(m.memory.string(p + 244, false).unwrap(), "b.dat");
    assert_eq!(call(&mut m, "FindNextFileA", &[find, p + 200]), 0);
    assert_eq!(call(&mut m, "FindClose", &[find]), 1);
    m.memory.write(p + 180, b"C:\\a.dat\0").unwrap();
    assert_eq!(call(&mut m, "GetFileAttributesA", &[p + 180]), 0x80);

    // FileMapping flush back to VFS
    let fh = call(
        &mut m,
        "CreateFileA",
        &[p + 180, 0xc000_0000, 0, 0, 3, 0, 0],
    );
    let map = call(&mut m, "CreateFileMappingA", &[fh, 0, 4, 0, 0, 0]);
    let view = call(&mut m, "MapViewOfFile", &[map, 2, 0, 0, 0]);
    assert_ne!(view, 0);
    m.memory.write(view, b"xyz").unwrap();
    assert_eq!(call(&mut m, "UnmapViewOfFile", &[view]), 1);
    assert_eq!(m.vfs.get("C:/a.dat").unwrap(), b"xyz");
    assert_eq!(call(&mut m, "CloseHandle", &[map]), 1);
    assert_eq!(call(&mut m, "CloseHandle", &[fh]), 1);

    // Interlocked ops + WaitForMultipleObjects(bWaitAll=TRUE) does not prematurely consume auto-reset event
    m.memory.write_u32(p + 600, 10).unwrap();
    assert_eq!(call(&mut m, "InterlockedIncrement", &[p + 600]), 11);
    assert_eq!(
        call(&mut m, "InterlockedCompareExchange", &[p + 600, 99, 11]),
        11
    );
    assert_eq!(m.memory.read_u32(p + 600).unwrap(), 99);
    let e1 = call(&mut m, "CreateEventA", &[0, 0, 1, 0]); // auto-reset, signaled
    let e2 = call(&mut m, "CreateEventA", &[0, 0, 0, 0]); // auto-reset, unsignaled
    m.memory.write_u32(p + 608, e1).unwrap();
    m.memory.write_u32(p + 612, e2).unwrap();
    assert_eq!(
        call_dll(
            &mut m,
            "kernel32.dll",
            "WaitForMultipleObjects",
            &[2, p + 608, 1, 0]
        ),
        0x102
    );
    // e1 must still be signaled when wait_all timed out!
    assert_eq!(
        call_dll(&mut m, "kernel32.dll", "WaitForSingleObject", &[e1, 0]),
        0
    );

    // Env & ExpandEnvironmentStringsA & MulDiv
    m.memory.write(p + 700, b"MY_DIR\0").unwrap();
    m.memory.write(p + 716, b"C:\\Games\0").unwrap();
    assert_eq!(
        call(&mut m, "SetEnvironmentVariableA", &[p + 700, p + 716]),
        1
    );
    m.memory.write(p + 732, b"%MY_DIR%\\bin\0").unwrap();
    assert!(call(&mut m, "ExpandEnvironmentStringsA", &[p + 732, p + 760, 64]) > 0);
    assert_eq!(m.memory.string(p + 760, false).unwrap(), r"C:\Games\bin");
    assert_eq!(call(&mut m, "MulDiv", &[10, 3, 4]), 8);
}

#[test]
fn win2k_ole_compare_heap_tz_gdi_cpu_and_ipc() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 8192, 0x3000, 4]);

    // CLSIDFromString & oleaut32 verified ordinals (#161, #200, #201, #202)
    let clsid_w: Vec<u16> = "{1440AD10-6AA8-11D1-B6F9-00A024DDAFD1}\0"
        .encode_utf16()
        .collect();
    for (i, u) in clsid_w.iter().enumerate() {
        m.memory.write_u16(p + i as u32 * 2, *u).unwrap();
    }
    assert_eq!(
        call_dll(&mut m, "ole32.dll", "CLSIDFromString", &[p, p + 128]),
        0
    );
    assert_eq!(m.memory.read_u32(p + 128).unwrap(), 0x1440_ad10);
    assert_eq!(m.memory.read_u16(p + 132).unwrap(), 0x6aa8);
    assert_eq!(
        call_dll(&mut m, "oleaut32.dll", "#161", &[p, p + 160]),
        0x8002_9c4a
    );
    assert_eq!(call_dll(&mut m, "oleaut32.dll", "#200", &[0, p + 160]), 1);
    assert_eq!(call_dll(&mut m, "oleaut32.dll", "#201", &[0, 0]), 0);
    assert_eq!(
        call_dll(&mut m, "oleaut32.dll", "#202", &[p + 160]),
        0x8000_4001
    );

    // CompareStringA/W, HeapValidate, GetTimeZoneInformation
    m.memory.write(p + 256, b"Alpha\0").unwrap();
    m.memory.write(p + 272, b"alpha\0").unwrap();
    assert_eq!(
        call_dll(
            &mut m,
            "kernel32.dll",
            "CompareStringA",
            &[0x400, 1, p + 256, u32::MAX, p + 272, u32::MAX]
        ),
        2 // CSTR_EQUAL
    );
    let h = call(&mut m, "GetProcessHeap", &[]);
    assert_eq!(
        call_dll(&mut m, "kernel32.dll", "HeapValidate", &[h, 0, 0]),
        1
    );
    assert_ne!(
        call_dll(&mut m, "kernel32.dll", "GetTimeZoneInformation", &[p + 320]),
        u32::MAX
    );

    // SaveDC / RestoreDC & GetTextMetricsA & AdjustWindowRectEx & MapDialogRect
    let hdc = call_dll(&mut m, "user32.dll", "GetDC", &[0]);
    let saved = call_dll(&mut m, "gdi32.dll", "SaveDC", &[hdc]);
    assert!(saved > 0);
    assert_eq!(
        call_dll(&mut m, "gdi32.dll", "SetBkColor", &[hdc, 0x0011_2233]),
        0x00ff_ffff
    );
    assert_eq!(call_dll(&mut m, "gdi32.dll", "RestoreDC", &[hdc, saved]), 1);
    assert_eq!(
        call_dll(&mut m, "gdi32.dll", "GetBkColor", &[hdc]),
        0x00ff_ffff
    );
    assert_eq!(
        call_dll(&mut m, "gdi32.dll", "GetTextMetricsA", &[hdc, p + 512]),
        1
    );
    assert!(m.memory.read_u32(p + 512).unwrap() > 0);
    m.memory.write_u32(p + 600, 10).unwrap();
    m.memory.write_u32(p + 604, 10).unwrap();
    m.memory.write_u32(p + 608, 110).unwrap();
    m.memory.write_u32(p + 612, 110).unwrap();
    assert_eq!(
        call_dll(
            &mut m,
            "user32.dll",
            "AdjustWindowRectEx",
            &[p + 600, 0x00c0_0000, 0, 0x200]
        ),
        1
    );
    assert!((m.memory.read_u32(p + 604).unwrap() as i32) < 10);
    m.memory.write_u32(p + 620, 0).unwrap();
    m.memory.write_u32(p + 624, 0).unwrap();
    m.memory.write_u32(p + 628, 4).unwrap();
    m.memory.write_u32(p + 632, 8).unwrap();
    assert_eq!(
        call_dll(&mut m, "user32.dll", "MapDialogRect", &[0, p + 620]),
        1
    );
    assert!(m.memory.read_u32(p + 628).unwrap() > 0);
    assert!(m.memory.read_u32(p + 632).unwrap() > 0);

    // CPUID TSC flag, RDTSC monotonicity, SSE2 PSHUFLW / PSHUFHW
    let code = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    m.memory
        .write(
            code,
            &[
                0x0f, 0x31, // rdtsc
                0x89, 0xc6, // mov esi, eax
                0x0f, 0x31, // rdtsc
                0x29, 0xf0, // sub eax, esi
                0xf2, 0x0f, 0x70, 0xc0, 0x1b, // pshuflw xmm0, xmm0, 0x1b
                0xf3, 0x0f, 0x70, 0xc9, 0x1b, // pshufhw xmm1, xmm1, 0x1b
            ],
        )
        .unwrap();
    m.cpu.xmm[0] = 0x0003_0002_0001_0000u128;
    m.cpu.xmm[1] = 0x0007_0006_0005_0004u128 << 64;
    m.cpu.eip = code;
    for _ in 0..6 {
        m.step().unwrap();
    }
    assert!(m.cpu.regs[EAX] > 0);
    assert_eq!(m.cpu.xmm[0] as u64, 0x0000_0001_0002_0003);
    assert_eq!((m.cpu.xmm[1] >> 64) as u64, 0x0004_0005_0006_0007);

    // Cross-process IPC: named event, shared mapping, and PostThreadMessageA
    let ev_name = p + 700;
    let map_name = p + 740;
    m.memory.write(ev_name, b"STRATUM_TEST_EV\0").unwrap();
    m.memory.write(map_name, b"STRATUM_TEST_MAP\0").unwrap();
    let ev = call_dll(&mut m, "kernel32.dll", "CreateEventA", &[0, 1, 0, ev_name]);
    let map = call_dll(
        &mut m,
        "kernel32.dll",
        "CreateFileMappingA",
        &[u32::MAX, 0, 4, 0, 64, map_name],
    );
    let view = call_dll(&mut m, "kernel32.dll", "MapViewOfFile", &[map, 2, 0, 0, 64]);
    m.memory.write_u32(view, 0x1234_5678).unwrap();
    assert_eq!(
        call_dll(&mut m, "kernel32.dll", "UnmapViewOfFile", &[view]),
        1
    );

    let child_exe = include_bytes!("../../../../../web/public/hello.exe");
    m.vfs.mount("C:/child.exe", child_exe.to_vec());
    m.memory.write(p + 800, b"C:\\child.exe\0").unwrap();
    let si = p + 900;
    let pi = p + 1000;
    m.memory.bytes_mut(si, 68).unwrap().fill(0);
    m.memory.write_u32(si, 68).unwrap();
    m.memory.bytes_mut(pi, 16).unwrap().fill(0);
    assert_eq!(
        call_dll(
            &mut m,
            "kernel32.dll",
            "CreateProcessA",
            &[p + 800, 0, 0, 0, 1, 0, 0, 0, si, pi]
        ),
        1
    );
    let child_tid = m.memory.read_u32(pi + 12).unwrap();
    let mut child = m.spawn_pending().unwrap().expect("expected child process");
    let cp = call(&mut child, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    child.memory.write(cp, b"STRATUM_TEST_EV\0").unwrap();
    child.memory.write(cp + 64, b"STRATUM_TEST_MAP\0").unwrap();
    let cev = call_dll(&mut child, "kernel32.dll", "OpenEventA", &[2, 0, cp]);
    assert_ne!(cev, 0);
    assert_eq!(call_dll(&mut child, "kernel32.dll", "SetEvent", &[cev]), 1);
    assert_eq!(
        call_dll(&mut m, "kernel32.dll", "WaitForSingleObject", &[ev, 0]),
        0
    );
    let cmap = call_dll(
        &mut child,
        "kernel32.dll",
        "OpenFileMappingA",
        &[2, 0, cp + 64],
    );
    assert_ne!(cmap, 0);
    let cview = call_dll(
        &mut child,
        "kernel32.dll",
        "MapViewOfFile",
        &[cmap, 2, 0, 0, 64],
    );
    assert_eq!(child.memory.read_u32(cview).unwrap(), 0x1234_5678);
    assert_eq!(
        call_dll(
            &mut m,
            "user32.dll",
            "PostThreadMessageA",
            &[child_tid, 0x401, 0xaa, 0xbb]
        ),
        1
    );
    child.drain_ipc_messages();
    assert!(child
        .gui
        .queue
        .iter()
        .any(|msg| msg.fields == [0, 0x401, 0xaa, 0xbb]));
}

#[test]
fn profiles_replace_sections_and_return_truncated_double_null_lists() {
    let mut m = machine();
    let p = 0x16000;
    let key = p + 32;
    let val = p + 64;
    let out = p + 512;
    let file = p + 128;
    m.memory.write(p, b"Video\0").unwrap();
    m.memory.write(key, b"width\0").unwrap();
    m.memory.write(val, b"0x320\0").unwrap();
    m.memory.write(file, b"C:\\app.ini\0").unwrap();
    assert_eq!(call(&mut m, "WriteProfileStringA", &[p, key, val]), 1);
    assert_eq!(call(&mut m, "GetProfileIntA", &[p, key, 0]), 800);
    assert_eq!(call(&mut m, "GetProfileStringA", &[p, key, 0, out, 4]), 3);
    assert_eq!(m.memory.bytes(out, 4).unwrap(), b"0x3\0");
    assert_eq!(call(&mut m, "WriteProfileStringA", &[p, key, 0]), 1);
    assert_eq!(call(&mut m, "GetProfileIntA", &[p, key, 640]), 640);
    let lines = b"width=1024\0height=768\0\0";
    m.memory.write(val, lines).unwrap();
    m.vfs.mount(
        "C:/app.ini",
        b"[Audio]\r\nGain=90\r\n[Video]\r\nold=y\r\n".to_vec(),
    );
    assert_eq!(
        call(&mut m, "WritePrivateProfileSectionA", &[p, val, file]),
        1
    );
    let count = call(&mut m, "GetPrivateProfileSectionA", &[p, out, 256, file]);
    assert_eq!(count as usize, lines.len() - 1);
    assert_eq!(m.memory.bytes(out, lines.len()).unwrap(), lines);
    assert_eq!(
        call(&mut m, "GetPrivateProfileSectionNamesA", &[out, 256, file]),
        12
    );
    assert_eq!(m.memory.bytes(out, 13).unwrap(), b"Audio\0Video\0\0");
    assert_eq!(
        call(
            &mut m,
            "GetPrivateProfileStringA",
            &[p, 0, 0, out, 256, file]
        ),
        13
    );
    assert_eq!(m.memory.bytes(out, 14).unwrap(), b"width\0height\0\0");
    m.memory.bytes_mut(out, 32).unwrap().fill(0xa5);
    assert_eq!(
        call(&mut m, "GetPrivateProfileSectionA", &[p, out, 8, file]),
        6
    );
    assert_eq!(m.memory.bytes(out, 9).unwrap(), b"width=\0\0\xa5");
    assert_eq!(
        call(&mut m, "WritePrivateProfileSectionA", &[p, 0, file]),
        1
    );
    assert_eq!(
        call(&mut m, "GetPrivateProfileSectionNamesA", &[out, 256, file]),
        6
    );
    assert_eq!(m.memory.bytes(out, 7).unwrap(), b"Audio\0\0");
}

#[test]
fn wide_profile_waits_for_vfs_and_preserves_unicode_bom() {
    let mut m = machine();
    let p = 0x16000;
    let w = |s: &str| {
        s.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let path = r"C:\app.ini";
    for (offset, s) in [
        (0, "表示\0"),
        (32, "名前\0"),
        (64, "霧\0"),
        (96, "C:\\app.ini\0"),
    ] {
        m.memory.write(p + offset, &w(s)).unwrap();
    }
    m.vfs.defer(path);
    let sp = m.cpu.regs[ESP];
    for v in [p + 96, p + 64, p + 32, p, 0x1234] {
        m.cpu.push(&mut m.memory, v).unwrap();
    }
    m.cpu.eip = m
        .imports
        .bind("kernel32.dll", "WritePrivateProfileStringW")
        .unwrap();
    let before = (m.cpu.eip, m.cpu.regs[ESP], m.steps);
    assert_eq!(m.step().unwrap(), State::Yield(crate::Yield::Message));
    assert_eq!((m.cpu.eip, m.cpu.regs[ESP], m.steps), before);
    assert_eq!(m.vfs.request(), Some("c:/app.ini"));
    m.vfs
        .mount(path, w("\u{feff}[表示]\r\n名前=星\r\n[保存]\r\n値=1\r\n"));
    m.step().unwrap();
    assert_eq!((m.cpu.regs[ESP], m.cpu.regs[EAX]), (sp, 1));
    assert_eq!(
        m.vfs.files["c:/app.ini"],
        w("\u{feff}[表示]\r\n名前=霧\r\n[保存]\r\n値=1\r\n")
    );
    assert_eq!(
        call(
            &mut m,
            "GetPrivateProfileStringW",
            &[p, p + 32, 0, p + 128, 32, p + 96]
        ),
        1
    );
    assert_eq!(m.memory.string(p + 128, true).unwrap(), "霧");
}

#[test]
fn lazy_game_files_report_metadata_and_immediate_directories_without_reading() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    let out = p + 512;
    let w = |s: &str| {
        s.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let pak = "C:/Valve/Pak0.pak";
    m.vfs.defer(pak);
    m.vfs.note_file_size(pak, (1u64 << 32) + 123);
    m.vfs.defer("C:/Valve/maps/example.bsp");
    m.vfs.defer("C:/Valve/maps/sub/other.bsp");
    m.memory.write(p, b"C:\\valve\\pak0.pak\0").unwrap();
    assert_eq!(call(&mut m, "GetFileAttributesA", &[p]), 0x80);
    assert_eq!(call(&mut m, "GetFileAttributesExA", &[p, 0, out]), 1);
    assert_eq!(m.memory.read_u32(out + 28).unwrap(), 1);
    assert_eq!(m.memory.read_u32(out + 32).unwrap(), 123);
    m.memory.write(p, b"C:\\Valve\\*.pak\0").unwrap();
    let h = call(&mut m, "FindFirstFileExA", &[p, 0, out, 0, 0, 0]);
    assert_ne!(h, u32::MAX);
    assert_eq!(m.memory.string(out + 44, false).unwrap(), "Pak0.pak");
    assert_eq!(m.memory.read_u32(out + 28).unwrap(), 1);
    assert_eq!(m.memory.read_u32(out + 32).unwrap(), 123);
    assert_eq!(call(&mut m, "FindClose", &[h]), 1);

    m.memory.write(p, &w(r"C:\Valve\*.*")).unwrap();
    let h = call(&mut m, "FindFirstFileExW", &[p, 0, out, 1, 0, 0]);
    assert_ne!(h, u32::MAX);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0x10);
    assert_eq!(m.memory.string(out + 44, true).unwrap(), "maps");
    assert_eq!(call(&mut m, "FindNextFileW", &[h, out]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 18);
    assert_eq!(call(&mut m, "FindClose", &[h]), 1);
    assert_eq!(m.vfs.request(), None);
    assert!(!m.vfs.files.contains_key("c:/valve/pak0.pak"));
    m.vfs.mount(pak, vec![0; 7]);
    m.memory.write(p, &w(pak)).unwrap();
    assert_eq!(call(&mut m, "GetFileAttributesExW", &[p, 0, out]), 1);
    assert_eq!(m.memory.read_u32(out + 28).unwrap(), 0);
    assert_eq!(m.memory.read_u32(out + 32).unwrap(), 7);
}

#[test]
fn directory_creation_and_unicode_file_component_use_guest_units() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.memory.write(p, b"C:\\valve\0").unwrap();
    assert_eq!(call(&mut m, "CreateDirectoryA", &[p, 0]), 1);
    let w: Vec<_> = "C:\\valve\\設定\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    m.memory.write(p, &w).unwrap();
    assert_eq!(call(&mut m, "CreateDirectoryW", &[p, 0]), 1);
    assert_eq!(call(&mut m, "CreateDirectoryW", &[p, 0]), 0);
    assert_eq!(call(&mut m, "GetLastError", &[]), 183);
    let path = "C:\\valve\\設定\\user.cfg\0";
    let w: Vec<_> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
    m.memory.write(p, &w).unwrap();
    let count = call(&mut m, "GetFullPathNameW", &[p, 260, p + 128, p + 96]);
    assert_eq!(count as usize, path.encode_utf16().count() - 1);
    assert_eq!(
        m.memory
            .string(m.memory.read_u32(p + 96).unwrap(), true)
            .unwrap(),
        "user.cfg"
    );
}

#[test]
fn file_pointer_ex_and_handle_metadata_preserve_position_on_failure() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.vfs.mount("C:/game.dat", b"abcdef".to_vec());
    m.memory.write(p, b"C:\\game.dat\0").unwrap();
    let h = call(&mut m, "CreateFileA", &[p, 0x80000000, 0, 0, 3, 0, 0]);
    assert_ne!(h, u32::MAX);
    assert_eq!(call(&mut m, "FindClose", &[h]), 0);
    assert_eq!(call(&mut m, "GetFileSizeEx", &[h, p + 64]), 1);
    assert_eq!(m.memory.read_u32(p + 64).unwrap(), 6);
    assert_eq!(m.memory.read_u32(p + 68).unwrap(), 0);
    assert_eq!(call(&mut m, "GetFileInformationByHandle", &[h, p + 128]), 1);
    assert_eq!(m.memory.read_u32(p + 128 + 36).unwrap(), 6);
    assert_eq!(m.memory.read_u32(p + 128 + 40).unwrap(), 1);
    assert_eq!(
        call(
            &mut m,
            "SetFilePointerEx",
            &[h, (-2i32) as u32, u32::MAX, p + 96, 2]
        ),
        1
    );
    assert_eq!(m.memory.read_u32(p + 96).unwrap(), 4);
    assert_eq!(m.memory.read_u32(p + 100).unwrap(), 0);
    assert_eq!(
        call(
            &mut m,
            "SetFilePointerEx",
            &[h, (-5i32) as u32, u32::MAX, 0, 1]
        ),
        0
    );
    assert_eq!(call(&mut m, "GetLastError", &[]), 131);
    assert_eq!(call(&mut m, "SetFilePointerEx", &[h, 0, 1, 0, 0]), 0);
    assert_eq!(call(&mut m, "SetFilePointerEx", &[h, 0, 0, 1, 0]), 0);
    assert_eq!(call(&mut m, "ReadFile", &[h, p + 256, 2, p + 80, 0]), 1);
    assert_eq!(m.memory.bytes(p + 256, 2).unwrap(), b"ef");
    assert_eq!(call(&mut m, "CloseHandle", &[h]), 1);
}

#[test]
fn dll_load_waits_for_transitive_imports_on_guest_path_before_binding_data() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.memory
        .write(p, b"Path\0C:\\missing;\"C:\\My Libs\";\0")
        .unwrap();
    assert_eq!(call(&mut m, "SetEnvironmentVariableA", &[p, p + 5]), 1);
    let root = "c:/游戏/bin/engine.dll";
    let child = "c:/my libs/child.dll";
    let data = "c:/my libs/state.dll";
    for path in [root, child, data] {
        m.vfs.defer(path);
    }
    // Use an ordinal import whose IAT is in a read-only section. The last
    // DLL exports a data address that callers dereference without a call.
    let importer = |name: &[u8]| {
        let mut dll = build_mini_dll(0x1000_0000);
        for (offset, word) in [
            (0x98 + 104, 0x2100u32),
            (0x98 + 108, 40),
            (0x210c, 0x2140),
            (0x2110, 0x2180),
            (0x2180, 0x8000_000b),
        ] {
            dll[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        dll[0x2140..0x2140 + name.len()].copy_from_slice(name);
        dll
    };
    let mut state = build_mini_dll(0x1000_0000);
    state[0x202c..0x2030].copy_from_slice(&0x1100u32.to_le_bytes());
    for (path, dll) in [
        (root, importer(b"child.dll")),
        (child, importer(b"state.dll")),
        (data, state),
    ] {
        assert!(matches!(
            crate::loader::load_library(&mut m, r"bin\engine").unwrap(),
            Action::Wait
        ));
        assert_eq!(m.vfs.request(), Some(path));
        assert!(m.win.loader.modules.is_empty());
        assert!(m.win.loader.pending_init.is_empty());
        m.vfs.mount(path, dll);
    }
    m.memory.write(p, b"bin\\engine\0").unwrap();
    let base = call_dll(&mut m, "kernel32.dll", "LoadLibraryA", &[p]);
    let dep = m.win.loader.by_name("child.dll").unwrap().base;
    let state = m.win.loader.by_name("state.dll").unwrap().base;
    assert_eq!(m.win.loader.modules.len(), 3);
    assert_eq!(m.memory.read_u32(base + 0x2180).unwrap(), dep + 0x1030);
    assert_eq!(m.memory.read_u32(dep + 0x2180).unwrap(), state + 0x1100);
    for dll in [base, dep, state] {
        assert_eq!(m.memory.read_u32(dll + 0x1100).unwrap(), 0x55aa_1234);
        assert_eq!(m.memory.page_flags(dll + 0x2180), Some(crate::memory::READ));
        assert!(m.memory.write_u32(dll + 0x2180, 0).is_err());
    }
}

#[test]
fn environment_blocks_are_sorted_terminated_snapshots_and_debugger_flag_uses_peb() {
    let mut m = machine();
    let empty = call(&mut m, "GetEnvironmentStringsW", &[]);
    assert_eq!(m.memory.read_u32(empty).unwrap(), 0);
    assert_eq!(call(&mut m, "FreeEnvironmentStringsW", &[empty]), 1);
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.memory.write(p, b"Path\0C:\\bin\0").unwrap();
    assert_eq!(call(&mut m, "SetEnvironmentVariableA", &[p, p + 5]), 1);
    m.win.env.insert("APP".into(), "東京".into());
    let wide = call(&mut m, "GetEnvironmentStringsW", &[]);
    let narrow = call(&mut m, "GetEnvironmentStrings", &[]);
    assert_eq!(call(&mut m, "SetEnvironmentVariableA", &[p, 0]), 1);
    let snapshot = "APP=東京\0PATH=C:\\bin\0\0";
    let utf16: Vec<_> = snapshot.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let ansi = encoding_rs::SHIFT_JIS.encode(snapshot).0;
    assert_eq!(m.memory.bytes(wide, utf16.len()).unwrap(), utf16);
    assert_eq!(m.memory.bytes(narrow, ansi.len()).unwrap(), &*ansi);
    assert_eq!(call(&mut m, "FreeEnvironmentStringsW", &[wide]), 1);
    assert_eq!(call(&mut m, "FreeEnvironmentStringsA", &[narrow]), 1);
    assert_eq!(call(&mut m, "IsDebuggerPresent", &[]), 0);
    m.memory.write_u8(crate::runtime::PEB + 2, 1).unwrap();
    assert_eq!(call(&mut m, "IsDebuggerPresent", &[]), 1);
}

#[test]
fn relative_library_paths_and_premounted_thunks_resolve_the_guest_module() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.vfs.mount("c:/游戏/engine.dll", vec![0]);
    m.vfs.defer("c:/windows/system32/engine.dll");
    assert!(!crate::loader::request_deferred_dll(&mut m, "engine.dll"));
    let path = "c:/游戏/bin/engine.dll";
    m.vfs.defer(path);
    assert!(crate::loader::request_deferred_dll(&mut m, r"bin\engine"));
    assert_eq!(m.vfs.request(), Some(path));
    m.vfs.mount(path, build_mini_dll(0x1000_0000));
    m.imports.bind("engine.dll", "add_two").unwrap();
    m.memory.write(p, b"bin\\engine\0").unwrap();
    let h = call_dll(&mut m, "kernel32.dll", "LoadLibraryA", &[p]);
    assert_eq!(m.win.loader.by_base(h).unwrap().path, path);
    assert_eq!(call(&mut m, "GetModuleHandleA", &[p]), h);
    assert_eq!(call(&mut m, "GetProcAddress", &[h, 11]), h + 0x1030);
}

#[test]
fn deferred_static_import_waits_then_initializes_and_returns_to_original_caller() {
    let mut m = machine();
    let path = "C:/游戏/engine.dll";
    m.vfs.defer(path);
    let sp = m.cpu.regs[ESP];
    m.cpu.push(&mut m.memory, 0x1234).unwrap();
    m.cpu.eip = m.imports.bind("engine.dll", "#11").unwrap();
    let before = (m.cpu.eip, m.cpu.regs[ESP], m.steps);
    assert_eq!(m.step().unwrap(), State::Yield(crate::Yield::Message));
    assert_eq!((m.cpu.eip, m.cpu.regs[ESP], m.steps), before);
    assert_eq!(m.vfs.request(), Some("c:/游戏/engine.dll"));
    m.vfs.mount(path, build_mini_dll(0x1000_0000));
    for _ in 0..32 {
        m.step().unwrap();
        if m.cpu.eip == 0x1234 {
            break;
        }
    }
    assert_eq!(
        (m.cpu.eip, m.cpu.regs[ESP], m.cpu.regs[EAX]),
        (0x1234, sp, 0x55aa_1234)
    );
}

#[test]
fn registered_com_factory_uses_guest_iunknown_and_balances_references() {
    let mut m = machine();
    let page = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    let (obj, vt, clsid, iid, cookie, out) =
        (page, page + 32, page + 64, page + 80, page + 96, page + 100);
    m.memory.write_u32(obj, vt).unwrap();
    m.memory.write_u32(obj + 4, 1).unwrap();
    m.memory.write_u32(clsid, 0x12345678).unwrap();
    m.memory.write_u32(iid, 0x87654321).unwrap();
    // Implement the four stdcall methods in guest memory. QueryInterface
    // records the IID's first DWORD and returns a new reference to this.
    let methods: &[&[u8]] = &[
        &[
            0x8b, 0x44, 0x24, 4, 0x8b, 0x4c, 0x24, 8, 0x8b, 0x09, 0x89, 0x48, 8, 0xff, 0x40, 4,
            0x8b, 0x54, 0x24, 12, 0x89, 0x02, 0x31, 0xc0, 0xc2, 12, 0,
        ],
        &[
            0x8b, 0x44, 0x24, 4, 0xff, 0x40, 4, 0x8b, 0x40, 4, 0xc2, 4, 0,
        ],
        &[
            0x8b, 0x44, 0x24, 4, 0xff, 0x48, 4, 0x8b, 0x40, 4, 0xc2, 4, 0,
        ],
        // Save pUnkOuter, write riid to *ppv and return the configured HRESULT.
        &[
            0x8b, 0x44, 0x24, 4, 0x8b, 0x4c, 0x24, 8, 0x89, 0x48, 12, 0x8b, 0x4c, 0x24, 12, 0x8b,
            0x54, 0x24, 16, 0x89, 0x0a, 0x8b, 0x40, 16, 0xc2, 16, 0,
        ],
    ];
    for (slot, code) in methods.iter().enumerate() {
        let addr = page + 256 + 64 * slot as u32;
        m.memory.write_u32(vt + slot as u32 * 4, addr).unwrap();
        m.memory.write(addr, code).unwrap();
    }
    let ole = |m: &mut Machine, n: &str, a: &[u32]| call_dll(m, "ole32.dll", n, a);
    let activate = |m: &mut Machine, ctx| ole(m, "CoCreateInstance", &[clsid, obj, ctx, iid, out]);
    assert_eq!(
        ole(&mut m, "CoRegisterClassObject", &[clsid, obj, 1, 1, cookie]),
        0
    );
    let token = m.memory.read_u32(cookie).unwrap();
    assert_ne!(token, 0);
    assert_eq!(m.memory.read_u32(obj + 4).unwrap(), 2);
    assert_eq!(activate(&mut m, 4), 0x80040154);
    for hr in [0, 0x80004002, 0] {
        m.memory.write_u32(obj + 16, hr).unwrap();
        assert_eq!(activate(&mut m, 7), hr);
        assert_eq!(m.memory.read_u32(obj + 8).unwrap(), 1); // IID_IClassFactory
        assert_eq!(m.memory.read_u32(obj + 12).unwrap(), obj);
        assert_eq!(
            m.memory.read_u32(out).unwrap(),
            if hr == 0 { iid } else { 0 }
        );
        assert_eq!(m.memory.read_u32(obj + 4).unwrap(), 2);
        assert!(m.win.com_stack.is_empty());
    }
    assert_eq!(ole(&mut m, "CoRevokeClassObject", &[token]), 0);
    assert_eq!(ole(&mut m, "CoRevokeClassObject", &[token]), 0x80070057);
    assert_eq!(m.memory.read_u32(obj + 4).unwrap(), 1);
    assert_eq!(activate(&mut m, 7), 0x80040154);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    // Suspended single-use registration becomes visible exactly once.
    assert_eq!(
        ole(&mut m, "CoRegisterClassObject", &[clsid, obj, 1, 4, cookie]),
        0
    );
    let token = m.memory.read_u32(cookie).unwrap();
    assert_eq!(activate(&mut m, 7), 0x80040154);
    assert_eq!(ole(&mut m, "CoResumeClassObjects", &[]), 0);
    assert_eq!(activate(&mut m, 7), 0);
    assert_eq!(activate(&mut m, 7), 0x80040154);
    assert_eq!(ole(&mut m, "CoRevokeClassObject", &[token]), 0);
    assert_eq!(m.memory.read_u32(obj + 4).unwrap(), 1);
}

#[test]
fn streamed_reads_yield_before_retirement_and_respect_eof_and_guest_permissions() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    let path = "c:/huge.dat";
    let size = 0x5000_0000;
    m.vfs.enable_range_reads();
    m.vfs.defer(path);
    m.vfs.note_file_size(path, size as u64);
    m.memory.write(p, b"C:\\huge.dat\0").unwrap();
    let file = call(&mut m, "CreateFileA", &[p, 0x8000_0000, 3, 0, 3, 0, 0]);
    assert_ne!(file, u32::MAX);
    assert_eq!(m.vfs.request(), None);
    assert_eq!(call(&mut m, "GetFileSize", &[file, 0]), size);
    assert_eq!(
        call(&mut m, "SetFilePointer", &[file, (-8i32) as u32, 0, 2]),
        size - 8
    );

    let out = p + 32;
    let buf = p + 64;
    m.memory.write_u32(out, 0xdead_beef).unwrap();
    let sp = m.cpu.regs[ESP];
    for arg in [0, out, 4, buf, file, 0x1234] {
        m.cpu.push(&mut m.memory, arg).unwrap();
    }
    m.cpu.eip = m.imports.bind("kernel32.dll", "ReadFile").unwrap();
    let before = (m.steps, m.cpu.eip, m.cpu.regs[ESP]);
    assert_eq!(m.step().unwrap(), State::Yield(crate::Yield::Message));
    assert_eq!(before, (m.steps, m.cpu.eip, m.cpu.regs[ESP]));
    assert_eq!(m.memory.read_u32(out).unwrap(), 0xdead_beef);
    assert_eq!(m.vfs.request(), Some(path));
    assert_eq!(m.vfs.requested_range(), Some((size - 8, 8)));
    assert!(m.vfs.supply_range(path, 0, vec![0; 8]).is_err());
    assert!(m.vfs.supply_range(path, size - 8, vec![0; 7]).is_err());
    m.vfs
        .supply_range(path, size - 8, b"abcdefgh".to_vec())
        .unwrap();
    m.step().unwrap();
    assert_eq!(
        (m.cpu.eip, m.cpu.regs[ESP], m.cpu.regs[EAX]),
        (0x1234, sp, 1)
    );
    assert_eq!(m.memory.read_u32(out).unwrap(), 4);
    assert_eq!(m.memory.bytes(buf, 4).unwrap(), b"abcd");
    assert_eq!(call(&mut m, "ReadFile", &[file, buf, 100, out, 0]), 1);
    assert_eq!(m.memory.read_u32(out).unwrap(), 4);
    assert_eq!(m.memory.bytes(buf, 4).unwrap(), b"efgh");
    assert_eq!(call(&mut m, "ReadFile", &[file, buf, 100, out, 0]), 1);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    assert_eq!(m.vfs.request(), None);
    assert!(m.vfs.get(path).is_none());

    assert_eq!(call(&mut m, "SetFilePointer", &[file, 12, 0, 0]), 12);
    let symbol = Symbol {
        dll: "kernel32.dll".into(),
        name: "ReadFile".into(),
    };
    assert!(crate::hle::invoke(&mut m, &symbol, &[file, 0, 5, out, 0]).is_err());
    assert_eq!(m.vfs.request(), None);
    assert!(matches!(
        crate::hle::invoke(&mut m, &symbol, &[file, buf, 5, out, 0]).unwrap(),
        Action::Wait
    ));
    assert_eq!(m.vfs.requested_range(), Some((12, 2 << 20)));
}

#[test]
fn exchange_add_returns_old_value_and_wraps() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.memory.write_u32(p, u32::MAX).unwrap();
    assert_eq!(call(&mut m, "InterlockedExchangeAdd", &[p, 2]), u32::MAX);
    assert_eq!(m.memory.read_u32(p).unwrap(), 1);
    for name in ["AVIFileInit", "AVIFileInit", "AVIFileExit", "AVIFileExit"] {
        call_dll(&mut m, "avifil32.dll", name, &[]);
    }
}

#[test]
fn builtin_handles_expose_only_a_read_only_pe_header() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    for (api, dll) in [
        ("GetModuleHandleA", "KERNEL32"),
        ("LoadLibraryA", "user32.dll"),
    ] {
        m.memory.write(p, format!("{dll}\0").as_bytes()).unwrap();
        let handle = call(&mut m, api, &[p]);
        assert_ne!(handle, 0);
        assert_eq!(m.memory.bytes(handle, 2).unwrap(), b"MZ");
        let pe = handle + m.memory.read_u32(handle + 0x3c).unwrap();
        assert_eq!(m.memory.bytes(pe, 4).unwrap(), b"PE\0\0");
        assert_eq!(m.memory.read_u32(pe + 24 + 28).unwrap(), handle);
        assert_eq!(m.memory.read_u32(pe + 0x74).unwrap(), 16);
        assert_eq!(m.memory.read_u32(pe + 0x78).unwrap(), 0);
        assert_eq!(call(&mut m, "VirtualQuery", &[handle, p, 28]), 28);
        assert_eq!(m.memory.read_u32(p + 20).unwrap(), 2);
        assert_eq!(m.memory.read_u32(p + 24).unwrap(), 0x1000000);
        assert!(m.memory.write_u32(handle, 0).is_err());
        assert!(m.memory.fetch(handle).is_err());
        assert!(m.memory.read_u32(handle + 4094).is_err());
        assert!(m.memory.read_u8(handle + 4096).is_err());
    }
}

#[test]
fn keyboard_layout_scan_codes_and_extended_modifiers() {
    let mut m = machine();
    let p = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 4]);
    m.memory.write(p, b"00000409\0").unwrap();
    let layout = call_dll(&mut m, "user32.dll", "LoadKeyboardLayoutA", &[p, 0]);
    assert_eq!(layout, 0x04090409);
    for (code, mode, expected) in [
        (0x57, 0, 0x11),
        (0x11, 1, 0x57),
        (0x36, 3, 0xa1),
        (0x36, 1, 0x10),
        (0xe01d, 3, 0xa3),
        (0xbd, 2, 45),
    ] {
        assert_eq!(
            call_dll(
                &mut m,
                "user32.dll",
                "MapVirtualKeyExA",
                &[code, mode, layout]
            ),
            expected
        );
    }
}
