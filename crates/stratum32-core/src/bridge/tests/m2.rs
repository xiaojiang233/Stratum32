use super::{machine, Abi, Machine, State};
use crate::cpu::ESP;

fn invoke_checked(m: &mut Machine, dll: &str, name: &str, args: &[u32], abi: Abi) -> u32 {
    let sp_before = m.cpu.regs[ESP];
    // Write a guard sentinel right below the args frame (caller's preserved local slot).
    m.memory.write_u32(sp_before, 0xdead_beef).unwrap();
    let thunk = m.imports.bind(dll, name).unwrap();
    m.call_guest(thunk, args, abi).unwrap();
    let state = m.run_slice(64).unwrap();
    let State::CallbackReturned(ret) = state else {
        panic!("{dll}!{name} yielded {state:?}");
    };
    assert_eq!(
        m.cpu.regs[ESP], sp_before,
        "ESP mismatch after {dll}!{name}"
    );
    assert_eq!(
        m.memory.read_u32(sp_before).unwrap(),
        0xdead_beef,
        "stack sentinel clobbered by {dll}!{name}"
    );
    ret
}

#[test]
fn fixed_abi_slot_counts_preserve_esp_and_sentinels() {
    let mut m = machine();
    let hmutex = invoke_checked(
        &mut m,
        "kernel32.dll",
        "CreateMutexW",
        &[0, 0, 0],
        Abi::Stdcall,
    );
    assert_ne!(hmutex, 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "GetMenuState",
            &[0, 0, 0],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "user32.dll", "RemoveMenu", &[0, 0, 0], Abi::Stdcall),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "ChildWindowFromPoint",
            &[0x1234, 10, 20],
            Abi::Stdcall
        ),
        0x1234
    );
}

#[test]
fn nt5_sp4_identity_memory_cpu_features_and_virtual_protect() {
    let mut m = machine();
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetVersion", &[], Abi::Stdcall),
        0x0893_0005
    );
    let buf = invoke_checked(
        &mut m,
        "kernel32.dll",
        "VirtualAlloc",
        &[0, 8192, 0x3000, 0x04],
        Abi::Stdcall,
    );
    assert_ne!(buf, 0);

    // GetVersionExA (148 and 156)
    m.memory.write_u32(buf, 156).unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetVersionExA",
            &[buf],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(buf + 4).unwrap(), 5);
    assert_eq!(m.memory.read_u32(buf + 8).unwrap(), 0);
    assert_eq!(m.memory.read_u32(buf + 12).unwrap(), 2195);
    assert_eq!(m.memory.read_u32(buf + 16).unwrap(), 2);
    assert_eq!(m.memory.string(buf + 20, false).unwrap(), "Service Pack 4");
    assert_eq!(m.memory.read_u16(buf + 148).unwrap(), 4);
    assert_eq!(m.memory.read_u8(buf + 154).unwrap(), 1);

    // GetVersionExW (284) and invalid length rejection
    m.memory.write_u32(buf, 284).unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetVersionExW",
            &[buf],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(buf + 8).unwrap(), 0);
    assert_eq!(m.memory.read_u32(buf + 12).unwrap(), 2195);
    assert_eq!(m.memory.string(buf + 20, true).unwrap(), "Service Pack 4");
    assert_eq!(m.memory.read_u16(buf + 276).unwrap(), 4);
    assert_eq!(m.memory.read_u8(buf + 282).unwrap(), 1);
    m.memory.write_u32(buf, 12).unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetVersionExW",
            &[buf],
            Abi::Stdcall
        ),
        0
    );

    // Processor features match CPUID leaf 1 (MMX, SSE, SSE2)
    for pf in [3u32, 6, 10] {
        assert_eq!(
            invoke_checked(
                &mut m,
                "kernel32.dll",
                "IsProcessorFeaturePresent",
                &[pf],
                Abi::Stdcall
            ),
            1
        );
    }
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "IsProcessorFeaturePresent",
            &[99],
            Abi::Stdcall
        ),
        0
    );

    // GetSystemInfo + GlobalMemoryStatus(Ex) read from machine memory ledger
    invoke_checked(
        &mut m,
        "kernel32.dll",
        "GetSystemInfo",
        &[buf],
        Abi::Stdcall,
    );
    assert_eq!(m.memory.read_u32(buf + 4).unwrap(), 4096);
    assert_eq!(m.memory.read_u32(buf + 20).unwrap(), 1);

    invoke_checked(
        &mut m,
        "kernel32.dll",
        "GlobalMemoryStatus",
        &[buf],
        Abi::Stdcall,
    );
    assert_eq!(m.memory.read_u32(buf + 8).unwrap(), m.memory.size());

    m.memory.write_u32(buf, 64).unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GlobalMemoryStatusEx",
            &[buf],
            Abi::Stdcall
        ),
        1
    );
    let phys = u64::from_le_bytes(m.memory.bytes(buf + 8, 8).unwrap().try_into().unwrap());
    assert_eq!(phys, m.memory.size() as u64);

    // VirtualProtect + VirtualQuery + IsBadCodePtr
    let old_prot = buf + 4096;
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "VirtualProtect",
            &[buf, 4096, 0x02, old_prot], // PAGE_READONLY
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(old_prot).unwrap(), 0x04); // PAGE_READWRITE
    assert!(m.memory.write_u32(buf, 1).is_err());
    let mbi = buf + 4096 + 32;
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "VirtualQuery",
            &[buf, mbi, 28],
            Abi::Stdcall
        ),
        28
    );
    assert_eq!(m.memory.read_u32(mbi).unwrap(), buf);
    assert_eq!(m.memory.read_u32(mbi + 20).unwrap(), 0x02);
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "IsBadCodePtr", &[buf], Abi::Stdcall),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "IsBadCodePtr", &[0], Abi::Stdcall),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "VirtualProtect",
            &[buf, 4096, 0x04, old_prot],
            Abi::Stdcall
        ),
        1
    );
}

#[test]
fn wgetmainargs_parses_quoted_wide_arguments() {
    let mut m = machine();
    let cmd = r#""C:\App Dir\test.exe" alpha "two words" c:\dir\"quoted\""#;
    let utf16: Vec<u8> = cmd
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    m.memory.write(crate::runtime::CMD_W, &utf16).unwrap();
    let out = invoke_checked(
        &mut m,
        "kernel32.dll",
        "VirtualAlloc",
        &[0, 4096, 0x3000, 0x04],
        Abi::Stdcall,
    );
    let rc = invoke_checked(
        &mut m,
        "msvcrt.dll",
        "__wgetmainargs",
        &[out, out + 4, out + 8, 0, out + 12],
        Abi::Cdecl,
    );
    assert_eq!(rc, 0);
    let argc = m.memory.read_u32(out).unwrap();
    let argv = m.memory.read_u32(out + 4).unwrap();
    let env = m.memory.read_u32(out + 8).unwrap();
    assert_eq!(argc, 4);
    assert_eq!(
        m.memory
            .string(m.memory.read_u32(argv).unwrap(), true)
            .unwrap(),
        r"C:\App Dir\test.exe"
    );
    assert_eq!(
        m.memory
            .string(m.memory.read_u32(argv + 4).unwrap(), true)
            .unwrap(),
        "alpha"
    );
    assert_eq!(
        m.memory
            .string(m.memory.read_u32(argv + 8).unwrap(), true)
            .unwrap(),
        "two words"
    );
    assert_eq!(
        m.memory
            .string(m.memory.read_u32(argv + 12).unwrap(), true)
            .unwrap(),
        r#"c:\dir"quoted""#
    );
    assert_eq!(m.memory.read_u32(argv + 16).unwrap(), 0);
    assert_eq!(m.memory.read_u32(env).unwrap(), 0);
}

#[test]
fn mutex_semaphore_and_nt5_registry_contracts() {
    let mut m = machine();
    let buf = invoke_checked(
        &mut m,
        "kernel32.dll",
        "VirtualAlloc",
        &[0, 4096, 0x3000, 0x04],
        Abi::Stdcall,
    );
    // Named mutex: initial owner, recursion, duplicate returns ERROR_ALREADY_EXISTS (183).
    m.memory.write(buf, b"DemoMutex\0").unwrap();
    let mx1 = invoke_checked(
        &mut m,
        "kernel32.dll",
        "CreateMutexA",
        &[0, 1, buf],
        Abi::Stdcall,
    );
    assert_ne!(mx1, 0);
    let mx2 = invoke_checked(
        &mut m,
        "kernel32.dll",
        "CreateMutexA",
        &[0, 0, buf],
        Abi::Stdcall,
    );
    assert_ne!(mx2, 0);
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetLastError", &[], Abi::Stdcall),
        183
    );
    // Recursive acquire on owning thread succeeds immediately.
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "WaitForSingleObject",
            &[mx2, 0],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "ReleaseMutex", &[mx1], Abi::Stdcall),
        1
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "ReleaseMutex", &[mx1], Abi::Stdcall),
        1
    );
    // Third release fails with ERROR_NOT_OWNER (288).
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "ReleaseMutex", &[mx1], Abi::Stdcall),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetLastError", &[], Abi::Stdcall),
        288
    );
    // Mutex owned by a non-active thread times out immediately on WaitForSingleObject(0).
    let mx_other = invoke_checked(
        &mut m,
        "kernel32.dll",
        "CreateMutexA",
        &[0, 0, 0],
        Abi::Stdcall,
    );
    if let Some(crate::vfs::Handle::Mutex(k)) = m.handles.table.get(&mx_other).cloned() {
        let st = m.win.mutexes.get_mut(&k).unwrap();
        st.owner = Some(999);
        st.depth = 1;
    }
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "WaitForSingleObject",
            &[mx_other, 0],
            Abi::Stdcall
        ),
        258 // WAIT_TIMEOUT
    );
    // Abandoning thread 999 wakes waiter with WAIT_ABANDONED_0 (0x80).
    for mx in m.win.mutexes.values_mut() {
        if mx.owner == Some(999) {
            mx.owner = None;
            mx.depth = 0;
            mx.abandoned = true;
        }
    }
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "WaitForSingleObject",
            &[mx_other, 0],
            Abi::Stdcall
        ),
        0x80
    );

    // Semaphore count, release, previous count, and ERROR_TOO_MANY_POSTS (298).
    let sem = invoke_checked(
        &mut m,
        "kernel32.dll",
        "CreateSemaphoreA",
        &[0, 1, 2, 0],
        Abi::Stdcall,
    );
    assert_ne!(sem, 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "WaitForSingleObject",
            &[sem, 0],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "WaitForSingleObject",
            &[sem, 0],
            Abi::Stdcall
        ),
        258
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "ReleaseSemaphore",
            &[sem, 2, buf + 64],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(buf + 64).unwrap(), 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "ReleaseSemaphore",
            &[sem, 1, buf + 64],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetLastError", &[], Abi::Stdcall),
        298
    );

    // Seeded Windows 2000 NT 5.0.2195 SP4 registry keys.
    m.memory
        .write(
            buf + 128,
            b"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\0",
        )
        .unwrap();
    let hkey_out = buf + 256;
    assert_eq!(
        invoke_checked(
            &mut m,
            "advapi32.dll",
            "RegOpenKeyExA",
            &[0x8000_0002, buf + 128, 0, 0x20019, hkey_out],
            Abi::Stdcall
        ),
        0
    );
    let hk = m.memory.read_u32(hkey_out).unwrap();
    m.memory.write(buf + 300, b"CurrentBuildNumber\0").unwrap();
    m.memory.write_u32(buf + 360, 32).unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "advapi32.dll",
            "RegQueryValueExA",
            &[hk, buf + 300, 0, buf + 364, buf + 400, buf + 360],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(m.memory.read_u32(buf + 364).unwrap(), 1); // REG_SZ
    assert_eq!(m.memory.string(buf + 400, false).unwrap(), "2195");
    invoke_checked(&mut m, "advapi32.dll", "RegCloseKey", &[hk], Abi::Stdcall);
}

#[test]
fn clipboard_synthesizes_ansi_and_unicode_and_enforces_owner() {
    let mut m = machine();
    let mem = invoke_checked(
        &mut m,
        "kernel32.dll",
        "GlobalAlloc",
        &[0x40, 64],
        Abi::Stdcall,
    );
    m.memory.write(mem, b"Win2000!\0").unwrap();
    // Open by hwnd 0x10001; hwnd 0x10002 is denied until closed.
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "OpenClipboard",
            &[0x10001],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "OpenClipboard",
            &[0x10002],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "user32.dll", "EmptyClipboard", &[], Abi::Stdcall),
        1
    );
    assert_eq!(
        invoke_checked(&mut m, "user32.dll", "GetClipboardOwner", &[], Abi::Stdcall),
        0x10001
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "SetClipboardData",
            &[1, mem], // CF_TEXT
            Abi::Stdcall
        ),
        mem
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "IsClipboardFormatAvailable",
            &[13], // CF_UNICODETEXT synthesized from CF_TEXT
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "EnumClipboardFormats",
            &[0],
            Abi::Stdcall
        ),
        1
    );
    let u16_ptr = invoke_checked(
        &mut m,
        "user32.dll",
        "GetClipboardData",
        &[13],
        Abi::Stdcall,
    );
    assert_eq!(m.memory.string(u16_ptr, true).unwrap(), "Win2000!");
    assert_eq!(
        invoke_checked(&mut m, "user32.dll", "CloseClipboard", &[], Abi::Stdcall),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "OpenClipboard",
            &[0x10002],
            Abi::Stdcall
        ),
        1
    );
}

#[test]
fn secondary_window_menu_renders_and_routes_wm_command() {
    use crate::classic::Item;
    use crate::gui::Window;
    let mut m = machine();
    m.classic.ensure_screen().unwrap();
    let pop = 0x30001;
    let bar = 0x30000;
    m.classic.menus.insert(
        pop,
        vec![Item {
            name: "New".into(),
            command: 201,
            flags: 0,
        }],
    );
    m.classic.menus.insert(
        bar,
        vec![Item {
            name: "Game".into(),
            command: pop,
            flags: 0x10,
        }],
    );
    let hwnd = 0x10002;
    let outer = crate::gdi::Rect::xywh(20, 20, 240, 160);
    let bmp = crate::gdi::Bitmap::host(234, 120).unwrap();
    m.graphics.surfaces.insert(hwnd, bmp);
    m.gui.secondary.insert(
        hwnd,
        Window {
            class_style: 0,
            hwnd,
            owner: 0,
            title: "Pinball".into(),
            proc: 0x401000,
            background: 0,
            style: 0x10cf_0000,
            ex_style: 0,
            menu: bar,
            outer,
            bounds: crate::gdi::Rect::new(0, 0, 234, 120),
            visible: true,
            enabled: true,
            destroying: false,
            invalid: None,
            erase: false,
            longs: Default::default(),
        },
    );
    m.gui.z_order.push(hwnd);
    m.classic.dirty = true;
    // Click "Game" on secondary menu bar (title bar height is 18, border is 4).
    let menu_r = crate::classic::secondary_menu_bar(&m.gui.secondary[&hwnd]).unwrap();
    assert!(m
        .post_pointer(0x201, 1, menu_r.left + 12, menu_r.top + 8)
        .unwrap());
    assert_eq!(m.classic.secondary_popup, Some((hwnd, 0)));
    // Click "New" inside popup (right below menu bar).
    assert!(m
        .post_pointer(0x201, 1, menu_r.left + 18, menu_r.bottom + 10)
        .unwrap());
    assert_eq!(m.classic.secondary_popup, None);
    let msg = m.gui.queue.pop_back().expect("expected WM_COMMAND");
    assert_eq!(msg.fields, [hwnd, 0x111, 201, 0]);
}

#[test]
fn imagelist_and_common_controls_contracts() {
    let mut m = machine();
    let buf = invoke_checked(
        &mut m,
        "kernel32.dll",
        "VirtualAlloc",
        &[0, 4096, 0x3000, 0x04],
        Abi::Stdcall,
    );
    let himl = invoke_checked(
        &mut m,
        "comctl32.dll",
        "ImageList_Create",
        &[16, 16, 1, 4, 4],
        Abi::Stdcall,
    );
    assert_ne!(himl, 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "comctl32.dll",
            "ImageList_ReplaceIcon",
            &[himl, u32::MAX, 0x5200_0001],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "comctl32.dll",
            "ImageList_GetImageCount",
            &[himl],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "comctl32.dll",
            "ImageList_SetBkColor",
            &[himl, 0x00ff_0000],
            Abi::Stdcall
        ),
        0xffff_ffff
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "comctl32.dll",
            "ImageList_GetIconSize",
            &[himl, buf, buf + 4],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(buf).unwrap(), 16);
    assert_eq!(m.memory.read_u32(buf + 4).unwrap(), 16);
    assert_eq!(
        invoke_checked(
            &mut m,
            "comctl32.dll",
            "ImageList_Destroy",
            &[himl],
            Abi::Stdcall
        ),
        1
    );

    // Create a host primary window and attach TreeView, ListView, and StatusBar.
    m.classic.setup(0, 0x10cf_0000, 0, 400, 300).unwrap();
    let hmain = 0x10001;
    m.gui.window = Some(crate::gui::Window {
        class_style: 0,
        hwnd: hmain,
        owner: 0,
        title: "Host".into(),
        proc: 0x401000,
        background: 0,
        style: 0x10cf_0000,
        ex_style: 0,
        menu: 0,
        outer: m.classic.outer,
        bounds: crate::gdi::Rect::new(0, 0, 394, 270),
        visible: true,
        enabled: true,
        destroying: false,
        invalid: None,
        erase: false,
        longs: Default::default(),
    });
    let cls_tv: Vec<u8> = "SysTreeView32\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    m.memory.write(buf + 64, &cls_tv).unwrap();
    let htv = invoke_checked(
        &mut m,
        "user32.dll",
        "CreateWindowExW",
        &[0, buf + 64, 0, 0x5000_0000, 0, 0, 150, 200, hmain, 1, 0, 0],
        Abi::Stdcall,
    );
    assert_ne!(htv, 0);
    let label: Vec<u8> = "HKLM\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    m.memory.write(buf + 128, &label).unwrap();
    m.memory.write_u32(buf + 200 + 24, buf + 128).unwrap(); // TVINSERTSTRUCTW.item.pszText
    let hitem = invoke_checked(
        &mut m,
        "user32.dll",
        "SendMessageW",
        &[htv, 0x1132, 0, buf + 200],
        Abi::Stdcall,
    );
    assert_eq!(hitem, 1);
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "SendMessageW",
            &[htv, 0x1105, 0, 0],
            Abi::Stdcall
        ),
        1
    );
    let ready: Vec<u8> = "Ready\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    m.memory.write(buf + 300, &ready).unwrap();
    let hsb = invoke_checked(
        &mut m,
        "comctl32.dll",
        "CreateStatusWindowW",
        &[0x1000_0000, buf + 300, hmain, 2],
        Abi::Stdcall,
    );
    assert_ne!(hsb, 0);
}

#[test]
fn oleaut32_bstr_variant_filetime_and_device_io_contracts() {
    let mut m = machine();
    let buf = invoke_checked(
        &mut m,
        "kernel32.dll",
        "VirtualAlloc",
        &[0, 4096, 0x3000, 0x04],
        Abi::Stdcall,
    );
    let txt: Vec<u8> = "7-Zip\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    m.memory.write(buf, &txt).unwrap();
    let bstr = invoke_checked(&mut m, "oleaut32.dll", "#2", &[buf], Abi::Stdcall);
    assert_ne!(bstr, 0);
    assert_eq!(m.memory.read_u32(bstr - 4).unwrap(), 10);
    assert_eq!(m.memory.string(bstr, true).unwrap(), "7-Zip");

    let v1 = buf + 128;
    let v2 = buf + 160;
    invoke_checked(&mut m, "oleaut32.dll", "#8", &[v1], Abi::Stdcall);
    m.memory.write_u16(v1, 8).unwrap(); // VT_BSTR
    m.memory.write_u32(v1 + 8, bstr).unwrap();
    assert_eq!(
        invoke_checked(&mut m, "oleaut32.dll", "#10", &[v2, v1], Abi::Stdcall),
        0
    );
    let bstr_copy = m.memory.read_u32(v2 + 8).unwrap();
    assert_ne!(bstr_copy, bstr);
    assert_eq!(m.memory.string(bstr_copy, true).unwrap(), "7-Zip");
    assert_eq!(
        invoke_checked(&mut m, "oleaut32.dll", "#9", &[v1], Abi::Stdcall),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "oleaut32.dll", "#9", &[v2], Abi::Stdcall),
        0
    );

    // FILETIME <-> SYSTEMTIME round-trip
    for (i, x) in [2000u16, 2, 0, 29, 12, 34, 56, 789].into_iter().enumerate() {
        m.memory.write_u16(buf + 256 + i as u32 * 2, x).unwrap();
    }
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "SystemTimeToFileTime",
            &[buf + 256, buf + 300],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "FileTimeToSystemTime",
            &[buf + 300, buf + 320],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u16(buf + 320).unwrap(), 2000);
    assert_eq!(m.memory.read_u16(buf + 322).unwrap(), 2);
    assert_eq!(m.memory.read_u16(buf + 326).unwrap(), 29);
    assert_eq!(m.memory.read_u16(buf + 328).unwrap(), 12);
    assert_eq!(m.memory.read_u16(buf + 330).unwrap(), 34);
    assert_eq!(m.memory.read_u16(buf + 332).unwrap(), 56);
    assert_eq!(m.memory.read_u16(buf + 334).unwrap(), 789);

    // DeviceIoControl returns ERROR_INVALID_HANDLE (6) for unknown handle.
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "DeviceIoControl",
            &[0x9999, 0x1234, 0, 0, 0, 0, 0, 0],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetLastError", &[], Abi::Stdcall),
        6
    );
}

#[test]
fn char_case_inplace_pushad_popad_and_win2k_absent_proc() {
    let mut m = machine();
    let buf = m.heap.alloc(&mut m.memory, 256, true).unwrap();

    // CharUpperA / CharLowerA in-place string conversion
    m.memory.write(buf, b"bAz\0").unwrap();
    assert_eq!(
        invoke_checked(&mut m, "user32.dll", "CharUpperA", &[buf], Abi::Stdcall),
        buf
    );
    assert_eq!(m.memory.string(buf, false).unwrap(), "BAZ");
    assert_eq!(
        invoke_checked(&mut m, "user32.dll", "CharLowerA", &[buf], Abi::Stdcall),
        buf
    );
    assert_eq!(m.memory.string(buf, false).unwrap(), "baz");

    // CharUpperW / CharLowerW in-place string conversion
    for (i, u) in "aB".encode_utf16().chain(std::iter::once(0)).enumerate() {
        m.memory.write_u16(buf + 64 + i as u32 * 2, u).unwrap();
    }
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "CharUpperW",
            &[buf + 64],
            Abi::Stdcall
        ),
        buf + 64
    );
    assert_eq!(m.memory.string(buf + 64, true).unwrap(), "AB");
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "CharLowerW",
            &[buf + 64],
            Abi::Stdcall
        ),
        buf + 64
    );
    assert_eq!(m.memory.string(buf + 64, true).unwrap(), "ab");

    // GetProcAddress(kernel32, "FlsAlloc") returns NULL + ERROR_PROC_NOT_FOUND (127) on NT 5.0 SP4.
    let k32 = invoke_checked(
        &mut m,
        "kernel32.dll",
        "GetModuleHandleA",
        &[0],
        Abi::Stdcall,
    );
    let _ = k32;
    let k32_name = buf + 128;
    m.memory.write(k32_name, b"kernel32.dll\0").unwrap();
    let hk32 = invoke_checked(
        &mut m,
        "kernel32.dll",
        "GetModuleHandleA",
        &[k32_name],
        Abi::Stdcall,
    );
    assert_ne!(hk32, 0);
    m.memory.write(buf + 160, b"FlsAlloc\0").unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetProcAddress",
            &[hk32, buf + 160],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetLastError", &[], Abi::Stdcall),
        127
    );

    // GetTextExtentPoint32A measures ASCII width without crashing.
    m.memory.write(buf + 192, b"Hello\0").unwrap();
    let hdc = invoke_checked(
        &mut m,
        "gdi32.dll",
        "CreateCompatibleDC",
        &[0],
        Abi::Stdcall,
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "gdi32.dll",
            "GetTextExtentPoint32A",
            &[hdc, buf + 192, 5, buf + 208],
            Abi::Stdcall
        ),
        1
    );
    assert!(m.memory.read_u32(buf + 208).unwrap() > 0);
    assert_eq!(m.memory.read_u32(buf + 212).unwrap(), 13);

    // PUSHAD / POPAD preserve all general-purpose registers and original ESP value on stack.
    let code = m
        .virtual_mem
        .virtual_alloc(&mut m.memory, 0, 4096, 0x3000, 0x40)
        .unwrap();
    // 60 = PUSHAD, 31 c0 = XOR EAX, EAX, 61 = POPAD, c3 = RET
    m.memory
        .write(code, &[0x60, 0x31, 0xc0, 0x61, 0xc3])
        .unwrap();
    m.cpu.regs[0] = 0x1111_1111;
    m.cpu.regs[1] = 0x2222_2222;
    m.cpu.regs[2] = 0x3333_3333;
    m.cpu.regs[3] = 0x4444_4444;
    let saved_sp = m.cpu.regs[4];
    m.cpu.regs[5] = 0x5555_5555;
    m.cpu.regs[6] = 0x6666_6666;
    m.cpu.regs[7] = 0x7777_7777;
    m.cpu.push(&mut m.memory, 0xDEAD_BEEF).unwrap();
    m.cpu.eip = code;
    let _ = m.run_slice(4);
    assert_eq!(m.cpu.regs[0], 0x1111_1111);
    assert_eq!(m.cpu.regs[1], 0x2222_2222);
    assert_eq!(m.cpu.regs[2], 0x3333_3333);
    assert_eq!(m.cpu.regs[3], 0x4444_4444);
    assert_eq!(m.cpu.regs[4], saved_sp);
    assert_eq!(m.cpu.regs[5], 0x5555_5555);
    assert_eq!(m.cpu.regs[6], 0x6666_6666);
    assert_eq!(m.cpu.regs[7], 0x7777_7777);
    assert_eq!(m.cpu.eip, 0xDEAD_BEEF);

    // XADD and ROR semantics
    let code2 = m
        .virtual_mem
        .virtual_alloc(&mut m.memory, 0, 4096, 0x3000, 0x40)
        .unwrap();
    let cell = code2 + 256;
    m.memory.write_u32(cell, 10).unwrap();
    // f0 0f c1 02 = LOCK XADD [edx], eax ; d3 c8 = ROR eax, cl
    m.memory
        .write(code2, &[0xf0, 0x0f, 0xc1, 0x02, 0xd3, 0xc8])
        .unwrap();
    m.cpu.regs[0] = 5;
    m.cpu.regs[1] = 1;
    m.cpu.regs[2] = cell;
    m.cpu.eip = code2;
    let _ = m.run_slice(2);
    assert_eq!(m.memory.read_u32(cell).unwrap(), 15);
    assert_eq!(m.cpu.regs[0], 5); // 10 rotated right by 1

    // LOCK CMPXCHG (equal and unequal paths) + SetErrorMode/GetErrorMode
    m.memory.write_u32(cell, 42).unwrap();
    // f0 0f b1 0a = LOCK CMPXCHG [edx], ecx ; f0 0f b1 0a
    m.memory
        .write(
            code2 + 16,
            &[0xf0, 0x0f, 0xb1, 0x0a, 0xf0, 0x0f, 0xb1, 0x0a],
        )
        .unwrap();
    m.cpu.regs[0] = 42;
    m.cpu.regs[1] = 99;
    m.cpu.regs[2] = cell;
    m.cpu.eip = code2 + 16;
    let _ = m.run_slice(1);
    assert_eq!(m.memory.read_u32(cell).unwrap(), 99);
    assert_eq!(m.cpu.regs[0], 42);
    // Second run: EAX (42) != [cell] (99), so EAX becomes 99 and [cell] stays 99.
    let _ = m.run_slice(1);
    assert_eq!(m.cpu.regs[0], 99);
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "SetErrorMode",
            &[0x8001],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetErrorMode", &[], Abi::Stdcall),
        0x8001
    );

    // SetWindowsHookExA / UnhookWindowsHookEx / CallNextHookEx + GetStartupInfoW
    let hhk = invoke_checked(
        &mut m,
        "user32.dll",
        "SetWindowsHookExA",
        &[5, 0x0040_1234, 0, 1],
        Abi::Stdcall,
    );
    assert_ne!(hhk, 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "CallNextHookEx",
            &[hhk, 0, 0, 0],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "UnhookWindowsHookEx",
            &[hhk],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "UnhookWindowsHookEx",
            &[hhk],
            Abi::Stdcall
        ),
        0
    );
    let si = cell + 16;
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetStartupInfoW",
            &[si],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(m.memory.read_u32(si).unwrap(), 68);

    // BT / BTS / BTR / BTC memory bit operations
    let bits = cell + 96;
    m.memory.write_u32(bits, 0b0101).unwrap();
    // 0f ba 22 02 = BT dword [edx], 2  ; 0f ba 2a 01 = BTS [edx], 1 ; 0f ba 32 00 = BTR [edx], 0
    m.memory
        .write(
            code2 + 48,
            &[
                0x0f, 0xba, 0x22, 0x02, 0x0f, 0xba, 0x2a, 0x01, 0x0f, 0xba, 0x32, 0x00,
            ],
        )
        .unwrap();
    m.cpu.regs[2] = bits;
    m.cpu.eip = code2 + 48;
    let _ = m.run_slice(1);
    assert_eq!(m.cpu.eflags & 1, 1); // bit 2 was 1
    let _ = m.run_slice(1);
    assert_eq!(m.cpu.eflags & 1, 0); // bit 1 was 0
    assert_eq!(m.memory.read_u32(bits).unwrap(), 0b0111);
    let _ = m.run_slice(1);
    assert_eq!(m.cpu.eflags & 1, 1); // bit 0 was 1
    assert_eq!(m.memory.read_u32(bits).unwrap(), 0b0110);

    // KUSER_SHARED_DATA (0x7ffe0000) reports NT 5.0 Workstation and is read-only.
    assert_eq!(m.memory.read_u32(0x7ffe_0260).unwrap(), 1);
    assert_eq!(m.memory.read_u32(0x7ffe_026c).unwrap(), 5);
    assert_eq!(m.memory.read_u32(0x7ffe_0270).unwrap(), 0);
    assert!(m.memory.write_u32(0x7ffe_026c, 6).is_err());

    // GetSystemDefaultLCID, SendMessageA(0), and GetClassInfoA on built-in class.
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetSystemDefaultLCID",
            &[],
            Abi::Stdcall
        ),
        0x0409
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "SendMessageA",
            &[0, 0x10, 0, 0],
            Abi::Stdcall
        ),
        0
    );
    m.memory.write(bits + 16, b"Button\0").unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "GetClassInfoA",
            &[0, bits + 16, bits + 64],
            Abi::Stdcall
        ),
        1
    );

    // Wide CRT string helpers + TranslateCharsetInfo + GetShortPathNameA + GetSystemWindowsDirectoryA
    let ws = bits + 128;
    for (i, u) in "AbC\\dE"
        .encode_utf16()
        .chain(std::iter::once(0))
        .enumerate()
    {
        m.memory.write_u16(ws + i as u32 * 2, u).unwrap();
    }
    let last_slash = invoke_checked(
        &mut m,
        "msvcrt.dll",
        "wcsrchr",
        &[ws, b'\\' as u32],
        Abi::Cdecl,
    );
    assert_eq!(m.memory.string(last_slash, true).unwrap(), "\\dE");
    assert_eq!(
        invoke_checked(&mut m, "msvcrt.dll", "towupper", &[b'a' as u32], Abi::Cdecl),
        b'A' as u32
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "msvcrt.dll",
            "iswxdigit",
            &[b'f' as u32],
            Abi::Cdecl
        ),
        1
    );
    let csi = bits + 256;
    assert_eq!(
        invoke_checked(
            &mut m,
            "gdi32.dll",
            "TranslateCharsetInfo",
            &[128, csi, 1],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(csi + 4).unwrap(), 932);
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetSystemWindowsDirectoryA",
            &[bits + 320, 64],
            Abi::Stdcall
        ),
        10
    );
    assert_eq!(m.memory.string(bits + 320, false).unwrap(), r"C:\WINDOWS");

    // Global atom table, shlwapi PathRemoveFileSpecW, _wcsdup, VerifyVersionInfoW, PCMPEQB/PMOVMSKB
    m.memory.write(bits + 400, b"StratumAtom\0").unwrap();
    let atom = invoke_checked(
        &mut m,
        "kernel32.dll",
        "GlobalAddAtomA",
        &[bits + 400],
        Abi::Stdcall,
    );
    assert!(atom >= 0xc000);
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GlobalGetAtomNameA",
            &[atom, bits + 440, 32],
            Abi::Stdcall
        ),
        11
    );
    assert_eq!(m.memory.string(bits + 440, false).unwrap(), "StratumAtom");

    let path_w = bits + 512;
    for (i, u) in r"C:\dir\app.exe"
        .encode_utf16()
        .chain(std::iter::once(0))
        .enumerate()
    {
        m.memory.write_u16(path_w + i as u32 * 2, u).unwrap();
    }
    assert_eq!(
        invoke_checked(
            &mut m,
            "shlwapi.dll",
            "PathRemoveFileSpecW",
            &[path_w],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.string(path_w, true).unwrap(), r"C:\dir");
    let dup = invoke_checked(&mut m, "msvcrt.dll", "_wcsdup", &[path_w], Abi::Cdecl);
    assert_eq!(m.memory.string(dup, true).unwrap(), r"C:\dir");

    // PCMPEQB xmm0, xmm0 ; PMOVMSKB eax, xmm0 -> 0xffff
    let sse_code = code2 + 80;
    m.memory
        .write(sse_code, &[0x66, 0x0f, 0x74, 0xc0, 0x66, 0x0f, 0xd7, 0xc0])
        .unwrap();
    m.cpu.eip = sse_code;
    let _ = m.run_slice(2);
    assert_eq!(m.cpu.regs[0], 0xffff);

    // RegEnumKeyA with non-zero index must not dereference index as a string pointer.
    let reg_buf = bits + 576;
    assert_eq!(
        invoke_checked(
            &mut m,
            "advapi32.dll",
            "RegEnumKeyA",
            &[0x8000_0002, 1, reg_buf, 64],
            Abi::Stdcall
        ),
        259 // ERROR_NO_MORE_ITEMS (no AV dereferencing index 1)
    );
    let bstr = invoke_checked(&mut m, "oleaut32.dll", "#2", &[path_w], Abi::Stdcall);
    assert_eq!(
        invoke_checked(&mut m, "oleaut32.dll", "#149", &[bstr], Abi::Stdcall),
        6
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "version.dll",
            "GetFileVersionInfoSizeA",
            &[bits + 400, bits + 640],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(
        invoke_checked(&mut m, "kernel32.dll", "GetLastError", &[], Abi::Stdcall),
        1812
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "SetThreadLocale",
            &[0x0409],
            Abi::Stdcall
        ),
        1
    );

    // BSF / BSR + GetPriorityClass / SetPriorityClass
    let bcode = code2 + 112;
    // 0f bc c6 = BSF eax, esi ; 0f bd d6 = BSR edx, esi
    m.memory
        .write(bcode, &[0x0f, 0xbc, 0xc6, 0x0f, 0xbd, 0xd6])
        .unwrap();
    m.cpu.regs[6] = 0b0010_0100;
    m.cpu.eip = bcode;
    let _ = m.run_slice(2);
    assert_eq!(m.cpu.regs[0], 2);
    assert_eq!(m.cpu.regs[2], 5);
    assert_eq!(m.cpu.eflags & 0x40, 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetPriorityClass",
            &[u32::MAX],
            Abi::Stdcall
        ),
        0x20
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "SetPriorityClass",
            &[u32::MAX, 0x80],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(
        invoke_checked(
            &mut m,
            "kernel32.dll",
            "GetPriorityClass",
            &[u32::MAX],
            Abi::Stdcall
        ),
        0x80
    );

    // Offline WinSock (ws2_32.dll / wsock32.dll ordinals) and GetWindowThreadProcessId
    let wsa = bits + 700;
    assert_eq!(
        invoke_checked(&mut m, "ws2_32.dll", "#115", &[0x0202, wsa], Abi::Stdcall),
        0
    );
    assert_eq!(m.memory.read_u16(wsa).unwrap(), 0x0202);
    assert_eq!(
        invoke_checked(
            &mut m,
            "wsock32.dll",
            "#23",
            &[2, 1, 6], // socket(AF_INET, SOCK_STREAM, IPPROTO_TCP)
            Abi::Stdcall
        ),
        u32::MAX
    );
    assert_eq!(
        invoke_checked(&mut m, "ws2_32.dll", "#111", &[], Abi::Stdcall),
        10051 // WSAENETUNREACH
    );
    assert_eq!(
        invoke_checked(&mut m, "ws2_32.dll", "#116", &[], Abi::Stdcall),
        0
    );
    // EnumProtocolsA (#1111) takes 3 args (LPINT, LPVOID, LPDWORD) and returns 0 protocols.
    m.memory.write_u32(bits + 760, 256).unwrap();
    assert_eq!(
        invoke_checked(
            &mut m,
            "wsock32.dll",
            "#1111",
            &[0, 0, bits + 760],
            Abi::Stdcall
        ),
        0
    );
    assert_eq!(m.memory.read_u32(bits + 760).unwrap(), 0);
    assert_eq!(
        invoke_checked(
            &mut m,
            "user32.dll",
            "GetWindowThreadProcessId",
            &[0x10001, bits + 680],
            Abi::Stdcall
        ),
        1
    );
    assert_eq!(m.memory.read_u32(bits + 680).unwrap(), 1);
}

#[test]
fn shlwapi_paths_keep_stdcall_stack_cp932_offsets_and_unc_roots() {
    let mut m = machine();
    let p = 0x16000;
    let q = p + 1024;
    let path = |m: &mut Machine, name: &str, args: &[u32]| {
        invoke_checked(m, "shlwapi.dll", name, args, Abi::Stdcall)
    };
    let wide = |m: &mut Machine, at: u32, s: &str| {
        m.memory
            .write(
                at,
                &s.encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap()
    };
    wide(&mut m, p, r#""C:\Program Files\demo.exe" -arg"#);
    let args = path(&mut m, "PathGetArgsW", &[p]);
    assert_eq!(m.memory.string(args, true).unwrap(), "-arg");
    path(&mut m, "PathRemoveArgsW", &[p]);
    path(&mut m, "PathUnquoteSpacesW", &[p]);
    assert_eq!(path(&mut m, "PathGetDriveNumberW", &[p]), 2);
    assert_eq!(path(&mut m, "PathSkipRootW", &[p]), p + 6);
    path(&mut m, "PathRemoveExtensionW", &[p]);
    assert_eq!(m.memory.string(p, true).unwrap(), r"C:\Program Files\demo");
    wide(&mut m, q, ".dat");
    assert_eq!(path(&mut m, "PathAddExtensionW", &[p, q]), 1);
    assert_eq!(path(&mut m, "PathAddExtensionW", &[p, q]), 0);
    path(&mut m, "PathQuoteSpacesW", &[p]);
    assert_eq!(
        m.memory.string(p, true).unwrap(),
        r#""C:\Program Files\demo.dat""#
    );
    // 表 contains a CP932 trail byte equal to ASCII backslash.
    let raw = encoding_rs::SHIFT_JIS.encode("C:\\表.exe\0").0;
    m.memory.write(p, &raw).unwrap();
    assert_eq!(path(&mut m, "PathFindFileNameA", &[p]), p + 3);
    assert_eq!(path(&mut m, "PathFindExtensionA", &[p]), p + 5);
    path(&mut m, "PathRemoveExtensionA", &[p]);
    assert_eq!(crate::win::ansi(&m, p).unwrap(), r"C:\表");
    wide(&mut m, p, r"\\host\share\a\..\..\b");
    assert_eq!(path(&mut m, "PathCanonicalizeW", &[q, p]), 1);
    assert_eq!(m.memory.string(q, true).unwrap(), r"\\host\share\b");
    assert_eq!(path(&mut m, "PathIsSameRootW", &[p, q]), 1);
    assert_eq!(path(&mut m, "PathStripToRootW", &[q]), 1);
    assert_eq!(path(&mut m, "PathIsRootW", &[q]), 1);
    assert_eq!(path(&mut m, "PathRemoveFileSpecW", &[q]), 0);
    assert_eq!(path(&mut m, "PathBuildRootA", &[p, 2]), p);
    assert_eq!(path(&mut m, "PathIsDirectoryA", &[p]), 1);
    m.memory.write(p, &[b'x'; 259]).unwrap();
    m.memory.write_u8(p + 259, 0).unwrap();
    m.memory.write_u8(p + 260, 0x7f).unwrap();
    assert_eq!(path(&mut m, "PathAddBackslashA", &[p]), 0);
    assert_eq!(m.memory.read_u8(p + 260).unwrap(), 0x7f);
}

#[test]
fn win2k_calendar_consistent_clock_formats_and_checked_conversion() {
    let mut m = machine();
    let p = 0x16000;
    let out = p + 256;
    let k = |m: &mut Machine, name: &str, args: &[u32]| {
        invoke_checked(m, "kernel32.dll", name, args, Abi::Stdcall)
    };
    // 2020-01-01 plus 59 days crosses leap day at midnight.
    m.clock_us = 59 * 86_400_000_000 + 13 * 3_600_000_000 + 9_000_000;
    k(&mut m, "GetSystemTime", &[p]);
    k(&mut m, "GetLocalTime", &[p + 32]);
    assert_eq!(
        m.memory.bytes(p, 16).unwrap(),
        m.memory.bytes(p + 32, 16).unwrap()
    );
    assert_eq!(m.memory.read_u16(p + 6).unwrap(), 29);
    assert_eq!(k(&mut m, "SystemTimeToFileTime", &[p, out]), 1);
    let ticks = u64::from_le_bytes(m.memory.bytes(out, 8).unwrap().try_into().unwrap());
    assert_eq!(ticks, 132_223_104_000_000_000 + m.clock_us / 1000 * 10000);
    assert_eq!(k(&mut m, "FileTimeToSystemTime", &[out, p + 64]), 1);
    assert_eq!(
        m.memory.bytes(p, 16).unwrap(),
        m.memory.bytes(p + 64, 16).unwrap()
    );
    let pat = p + 96;
    let write_w = |m: &mut Machine, s: &str| {
        m.memory
            .write(
                pat,
                &s.encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap()
    };
    write_w(&mut m, "yyyy'-'MM'-'dd dddd");
    let expected = "2020-02-29 Saturday";
    let size = k(&mut m, "GetDateFormatW", &[0x409, 0, p, pat, 0, 0]);
    assert_eq!(size as usize, expected.len() + 1);
    m.memory.write_u32(out, 0xdeadbeef).unwrap();
    assert_eq!(
        k(&mut m, "GetDateFormatW", &[0x409, 0, p, pat, out, size - 1]),
        0
    );
    assert_eq!(m.memory.read_u32(out).unwrap(), 0xdeadbeef);
    assert_eq!(k(&mut m, "GetLastError", &[]), 122);
    assert_eq!(
        k(&mut m, "GetDateFormatW", &[0x409, 0, p, pat, out, size]),
        size
    );
    assert_eq!(m.memory.string(out, true).unwrap(), expected);
    write_w(&mut m, "tt h':'mm':'ss");
    assert_eq!(
        k(&mut m, "GetTimeFormatW", &[0x411, 0, p, pat, out, 32]),
        11
    );
    assert_eq!(m.memory.string(out, true).unwrap(), "午後 1:00:09");
    assert_eq!(k(&mut m, "GetTimeFormatA", &[0x409, 14, p, 0, out, 32]), 6);
    assert_eq!(m.memory.string(out, false).unwrap(), "13:00");
    // 1900 is not a leap year. Neither invalid input may change the output.
    m.memory.write_u16(p, 1900).unwrap();
    m.memory.write_u32(out, 0xdeadbeef).unwrap();
    assert_eq!(k(&mut m, "SystemTimeToFileTime", &[p, out]), 0);
    assert_eq!(k(&mut m, "GetLastError", &[]), 87);
    m.memory.write(p, &(1u64 << 63).to_le_bytes()).unwrap();
    assert_eq!(k(&mut m, "FileTimeToSystemTime", &[p, out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0xdeadbeef);
}
