use super::{call, machine};
use crate::{bridge::Abi, gdi::Rect, gui::*, Machine, Output, State};

const CLASS: u32 = 0x16000;
const TITLE: u32 = 0x16100;
const TEXT: u32 = 0x16200;
const MSG: u32 = 0x16300;
const PS: u32 = 0x16400;
const DATA: u32 = 0x16500;

fn api(m: &mut Machine, dll: &str, name: &str, args: &[u32]) -> u32 {
    let before = m.cpu.snapshot();
    let thunk = m.imports.bind(dll, name).unwrap();
    m.call_guest(thunk, args, Abi::Stdcall).unwrap();
    let result = m.run_slice(128).unwrap();
    assert_eq!(m.cpu.snapshot(), before, "{dll}!{name}");
    let State::CallbackReturned(v) = result else {
        panic!("{dll}!{name} yielded {result:?}")
    };
    v
}
fn user(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    api(m, "user32.dll", name, args)
}
fn gdi(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    api(m, "gdi32.dll", name, args)
}

fn pixel(m: &Machine, x: usize, y: usize) -> [u8; 4] {
    let (w, _, data) = m.framebuffer().unwrap();
    let i = 4 * (y * w as usize + x);
    data[i..i + 4].try_into().unwrap()
}

fn setup_two_windows() -> (Machine, u32, u32, u32) {
    let mut m = machine();
    let proc = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // Return uMsg + 0x100 for custom WM_USER messages, else 0 for WM_CREATE/etc.
    // mov eax, [esp+8]; cmp eax, 0x400; jb +5; add eax, 0x100; ret 16; xor eax,eax; ret 16
    m.memory
        .write(
            proc,
            &[
                0x8b, 0x44, 0x24, 8, 0x3d, 0x00, 0x04, 0x00, 0x00, 0x72, 0x08, 0x05, 0x00, 0x01,
                0x00, 0x00, 0xc2, 0x10, 0x00, 0x31, 0xc0, 0xc2, 0x10, 0x00,
            ],
        )
        .unwrap();
    m.memory.write(TITLE, b"Main\0").unwrap();
    m.memory.write(TEXT, b"ChildWin\0").unwrap();
    m.memory.write_u32(CLASS + 4, proc).unwrap();
    m.memory.write_u32(CLASS + 36, TITLE).unwrap();
    let atom = user(&mut m, "RegisterClassA", &[CLASS]);
    let style = 0x10cf0000; // WS_VISIBLE | WS_OVERLAPPEDWINDOW
    let h1 = user(
        &mut m,
        "CreateWindowExA",
        &[0, atom, TITLE, style, 0, 0, 320, 240, 0, 0, 0, 0],
    );
    let h2 = user(
        &mut m,
        "CreateWindowExA",
        &[0, atom, TEXT, style, 60, 50, 200, 160, h1, 0, 0, 0],
    );
    assert!(h1 != 0 && h2 != 0 && h1 != h2);
    (m, h1, h2, proc)
}

#[test]
fn multi_top_level_windows_zorder_longs_and_surfaces() {
    let (mut m, h1, h2, proc) = setup_two_windows();
    let desktop = user(&mut m, "GetDesktopWindow", &[]);
    assert_ne!(desktop, 0);
    assert_eq!(user(&mut m, "IsWindow", &[desktop]), 1);
    assert_eq!(user(&mut m, "IsWindow", &[h1]), 1);
    assert_eq!(user(&mut m, "IsWindow", &[h2]), 1);
    assert_eq!(user(&mut m, "IsWindowVisible", &[h2]), 1);
    assert_eq!(user(&mut m, "IsWindowEnabled", &[h2]), 1);
    assert_eq!(user(&mut m, "GetParent", &[h2]), h1);
    assert_eq!(user(&mut m, "GetAncestor", &[h2, 2]), h1);
    assert_eq!(user(&mut m, "GetActiveWindow", &[]), h2);
    assert_eq!(user(&mut m, "GetForegroundWindow", &[]), h2);

    // GWL_USERDATA (-21), GWL_WNDPROC (-4), GWL_STYLE (-16).
    assert_eq!(user(&mut m, "GetWindowLongA", &[h2, (-4i32) as u32]), proc);
    assert_eq!(
        user(&mut m, "SetWindowLongW", &[h2, (-21i32) as u32, 0x12345678]),
        0
    );
    assert_eq!(
        user(&mut m, "GetWindowLongA", &[h2, (-21i32) as u32]),
        0x12345678
    );

    // Distinct surfaces: fill primary red, secondary blue, verify composed pixels.
    let dc1 = user(&mut m, "GetDC", &[h1]);
    let dc2 = user(&mut m, "GetDC", &[h2]);
    let red = gdi(&mut m, "CreateSolidBrush", &[0x0000ff]);
    let blue = gdi(&mut m, "CreateSolidBrush", &[0xff0000]);
    Rect::new(0, 0, 320, 240)
        .write(&mut m.memory, DATA)
        .unwrap();
    user(&mut m, "FillRect", &[dc1, DATA, red]);
    user(&mut m, "FillRect", &[dc2, DATA, blue]);
    user(&mut m, "ReleaseDC", &[h1, dc1]);
    user(&mut m, "ReleaseDC", &[h2, dc2]);
    m.compose_frame().unwrap();
    // Primary client top-left (24, 43) is outside secondary (60..260, 50..210).
    assert_eq!(pixel(&m, 30, 50), [255, 0, 0, 255]);
    // Inside secondary client area (e.g. 100, 100).
    assert_eq!(pixel(&m, 100, 100), [0, 0, 255, 255]);

    // ClientToScreen / ScreenToClient round-trip on secondary window.
    m.memory.write_u32(DATA, 10).unwrap();
    m.memory.write_u32(DATA + 4, 20).unwrap();
    assert_eq!(user(&mut m, "ClientToScreen", &[h2, DATA]), 1);
    let sx = m.memory.read_u32(DATA).unwrap() as i32;
    let sy = m.memory.read_u32(DATA + 4).unwrap() as i32;
    assert_eq!((sx, sy), (60 + 4 + 10, 50 + 4 + 19 + 20));
    assert_eq!(user(&mut m, "ScreenToClient", &[h2, DATA]), 1);
    assert_eq!(m.memory.read_u32(DATA).unwrap(), 10);
    assert_eq!(m.memory.read_u32(DATA + 4).unwrap(), 20);

    // SendMessageA to top-level WndProc runs guest callback and returns its value.
    assert_eq!(user(&mut m, "SendMessageA", &[h2, 0x405, 0, 0]), 0x505);

    // PostMessageA and GetCursorPos / SetCapture / ReleaseCapture.
    assert_eq!(user(&mut m, "SetCapture", &[h2]), 0);
    assert_eq!(user(&mut m, "ReleaseCapture", &[]), 1);
    assert_eq!(user(&mut m, "PostMessageA", &[h2, 0x409, 7, 9]), 1);
    assert_eq!(user(&mut m, "GetMessageA", &[MSG, h2, 0x409, 0x409]), 1);
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 7);
    assert_eq!(m.memory.read_u32(MSG + 12).unwrap(), 9);

    // Secondary title-bar drag updates outer rect; close button posts WM_CLOSE.
    m.post_pointer(WM_LBUTTONDOWN, 0, 80, 60).unwrap();
    m.post_pointer(WM_MOUSEMOVE, 0, 100, 70).unwrap();
    m.post_pointer(WM_LBUTTONUP, 0, 100, 70).unwrap();
    user(&mut m, "GetWindowRect", &[h2, DATA]);
    let moved = Rect::read(&m.memory, DATA).unwrap();
    assert_eq!((moved.left, moved.top), (80, 60));

    // Close button on moved secondary (right = 80+200 = 280, border=4 -> title.right=276, close=[258..274, 66..80]).
    m.gui.queue.clear();
    m.post_pointer(WM_LBUTTONDOWN, 0, 265, 72).unwrap();
    m.post_pointer(WM_LBUTTONUP, 0, 265, 72).unwrap();
    assert_eq!(
        user(&mut m, "GetMessageA", &[MSG, h2, WM_CLOSE, WM_CLOSE]),
        1
    );

    // BeginPaint/EndPaint on secondary & destroying secondary keeps primary intact.
    user(&mut m, "InvalidateRect", &[h2, 0, 0]);
    let pdc = user(&mut m, "BeginPaint", &[h2, PS]);
    assert_ne!(pdc, 0);
    assert_eq!(user(&mut m, "EndPaint", &[h2, PS]), 1);
    assert_eq!(user(&mut m, "DestroyWindow", &[h2]), 1);
    assert_eq!(user(&mut m, "IsWindow", &[h2]), 0);
    assert_eq!(user(&mut m, "IsWindow", &[h1]), 1);
    assert_eq!(m.window_title(), Some("Main"));
}

#[test]
fn listbox_combobox_progress_trackbar_and_dialog_helpers() {
    let (mut m, h1, h2, _) = setup_two_windows();
    user(&mut m, "DestroyWindow", &[h2]);
    let child_style = 0x50000000; // WS_CHILD | WS_VISIBLE
    let write_s = |m: &mut Machine, addr: u32, s: &str| {
        let mut bytes = s.as_bytes().to_vec();
        bytes.push(0);
        m.memory.write(addr, &bytes).unwrap();
    };

    // LISTBOX
    write_s(&mut m, DATA, "LISTBOX");
    let lb = user(
        &mut m,
        "CreateWindowExA",
        &[0, DATA, 0, child_style, 10, 10, 100, 60, h1, 201, 0, 0],
    );
    assert_eq!(user(&mut m, "GetDlgCtrlID", &[lb]), 201);
    write_s(&mut m, TEXT, "Alpha");
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x180, 0, TEXT]), 0);
    write_s(&mut m, TEXT, "Beta");
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x180, 0, TEXT]), 1);
    write_s(&mut m, TEXT, "bet");
    assert_eq!(
        user(&mut m, "SendMessageA", &[lb, 0x18f, u32::MAX, TEXT]),
        1
    );
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x18a, 1, 0]), 4);
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x189, 1, DATA]), 4);
    assert_eq!(m.memory.string(DATA, false).unwrap(), "Beta");
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x186, 0, 0]), 0);
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x188, 0, 0]), 0);
    // Click second row (client origin is 24,43 -> lb at 34,53, row 1 around y=72).
    m.gui.queue.clear();
    m.post_pointer(WM_LBUTTONDOWN, 0, 50, 72).unwrap();
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x188, 0, 0]), 1);
    assert_eq!(user(&mut m, "GetMessageA", &[MSG, h1, 0x111, 0x111]), 1);
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 201 | (1 << 16)); // LBN_SELCHANGE
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x182, 0, 0]), 1);
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x18b, 0, 0]), 1);
    assert_eq!(user(&mut m, "SendMessageA", &[lb, 0x184, 0, 0]), 0);

    // COMBOBOX
    write_s(&mut m, DATA, "COMBOBOX");
    let cb = user(
        &mut m,
        "CreateWindowExA",
        &[0, DATA, 0, child_style, 120, 10, 100, 21, h1, 202, 0, 0],
    );
    write_s(&mut m, TEXT, "One");
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x143, 0, TEXT]), 0);
    write_s(&mut m, TEXT, "Two");
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x143, 0, TEXT]), 1);
    m.gui.queue.clear();
    assert_eq!(user(&mut m, "PostMessageA", &[cb, 0x14f, 1, 0]), 1);
    assert_eq!(user(&mut m, "GetMessageA", &[MSG, cb, 0, 0]), 1);
    assert_eq!(user(&mut m, "DispatchMessageA", &[MSG]), 1);
    assert_eq!(
        m.gui.queue.pop_front().unwrap().fields,
        [h1, 0x111, 202 | (7 << 16), cb]
    ); // CB_SHOWDROPDOWN
       // Click second dropdown row (cb top=53, row_h=21 -> dropdown top=74, row 1 around y=92).
    m.gui.queue.clear();
    m.post_pointer(WM_LBUTTONDOWN, 0, 160, 92).unwrap();
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x147, 0, 0]), 1);
    assert_eq!(user(&mut m, "GetMessageA", &[MSG, h1, 0x111, 0x111]), 1);
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 202 | (1 << 16)); // CBN_SELCHANGE

    // Setting the closed field height must not change the list item height.
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x157, 0, 0]), 0);
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x153, u32::MAX, 19]), 0);
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x153, 0, 23]), 0);
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x154, u32::MAX, 0]), 19);
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x154, 0, 0]), 23);
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x153, 0, 0]), u32::MAX);
    assert_eq!(user(&mut m, "MoveWindow", &[cb, 120, 10, 100, 121, 0]), 1);
    assert_eq!(user(&mut m, "GetWindowRect", &[cb, DATA]), 1);
    let closed = Rect::read(&m.memory, DATA).unwrap();
    assert_eq!(closed.h(), 25);
    assert_eq!(
        user(
            &mut m,
            "MoveWindow",
            &[cb, 120, 10, 100, closed.h() as u32, 0]
        ),
        1
    );
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x152, 0, DATA]), 1);
    let open = Rect::read(&m.memory, DATA).unwrap();
    assert_eq!(
        (open.left, open.top, open.h()),
        (closed.left, closed.top, 121)
    );
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x14f, 1, 0]), 1);
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x157, 0, 0]), 1);
    m.post_pointer(WM_LBUTTONDOWN, 1, closed.left + 4, closed.bottom + 19)
        .unwrap();
    assert_eq!(user(&mut m, "SendMessageA", &[cb, 0x147, 0, 0]), 0);

    // Progress bar (msctls_progress32)
    write_s(&mut m, DATA, "msctls_progress32");
    let pb = user(
        &mut m,
        "CreateWindowExA",
        &[0, DATA, 0, child_style, 10, 90, 120, 18, h1, 203, 0, 0],
    );
    user(&mut m, "SendMessageA", &[pb, 0x406, 0, 200]); // PBM_SETRANGE32
    user(&mut m, "SendMessageA", &[pb, 0x402, 50, 0]); // PBM_SETPOS
    user(&mut m, "SendMessageA", &[pb, 0x403, 25, 0]); // PBM_DELTAPOS
    user(&mut m, "SendMessageA", &[pb, 0x404, 10, 0]); // PBM_SETSTEP
    user(&mut m, "SendMessageA", &[pb, 0x405, 0, 0]); // PBM_STEPIT
    assert_eq!(user(&mut m, "SendMessageA", &[pb, 0x408, 0, 0]), 85); // PBM_GETPOS

    // Trackbar (msctls_trackbar32)
    write_s(&mut m, DATA, "msctls_trackbar32");
    let tb = user(
        &mut m,
        "CreateWindowExA",
        &[0, DATA, 0, child_style, 10, 120, 120, 24, h1, 204, 0, 0],
    );
    assert_eq!(user(&mut m, "SendMessageA", &[tb, 0x402, 0, 0]), 100); // TBM_GETRANGEMAX
    user(&mut m, "SendMessageA", &[tb, 0x407, 0, 5]); // TBM_SETRANGEMIN
    user(&mut m, "SendMessageA", &[tb, 0x408, 0, 50]); // TBM_SETRANGEMAX
    assert_eq!(user(&mut m, "SendMessageA", &[tb, 0x401, 0, 0]), 5);
    assert_eq!(user(&mut m, "SendMessageA", &[tb, 0x402, 0, 0]), 50);
    user(&mut m, "SendMessageA", &[tb, 0x405, 1, 33]); // TBM_SETPOS
    assert_eq!(user(&mut m, "SendMessageA", &[tb, 0x400, 0, 0]), 33); // TBM_GETPOS
    user(&mut m, "SendMessageA", &[tb, 0x407, 0, 101]);
    assert_eq!(user(&mut m, "SendMessageA", &[tb, 0x400, 0, 0]), 101);
    user(&mut m, "SendMessageA", &[tb, 0x407, 0, i32::MIN as u32]);
    user(&mut m, "SendMessageA", &[tb, 0x408, 0, i32::MAX as u32]);
    let i = m.classic.child(tb).unwrap();
    let width = m.classic.controls[i].rect.w();
    m.classic.controls[i].set_track_x(width);
    assert_eq!(
        user(&mut m, "SendMessageA", &[tb, 0x400, 0, 0]),
        i32::MAX as u32
    );

    // Dialog item helpers & EM_GETSEL
    write_s(&mut m, DATA, "EDIT");
    let ed = user(
        &mut m,
        "CreateWindowExA",
        &[0, DATA, 0, child_style, 10, 150, 100, 20, h1, 205, 0, 0],
    );
    write_s(&mut m, TEXT, "Hello");
    assert_eq!(user(&mut m, "SetDlgItemTextA", &[h1, 205, TEXT]), 1);
    assert_eq!(user(&mut m, "GetDlgItemTextA", &[h1, 205, DATA, 32]), 5);
    assert_eq!(m.memory.string(DATA, false).unwrap(), "Hello");
    user(&mut m, "SendMessageA", &[ed, 0xb1, 1, 4]);
    assert_eq!(
        user(&mut m, "SendMessageA", &[ed, 0xb0, MSG, MSG + 4]),
        1 | (4 << 16)
    );
    assert_eq!(m.memory.read_u32(MSG).unwrap(), 1);
    assert_eq!(m.memory.read_u32(MSG + 4).unwrap(), 4);

    write_s(&mut m, DATA, "BUTTON");
    user(
        &mut m,
        "CreateWindowExA",
        &[0, DATA, 0, child_style | 3, 120, 150, 80, 20, h1, 206, 0, 0],
    );
    assert_eq!(user(&mut m, "IsDlgButtonChecked", &[h1, 206]), 0);
    assert_eq!(user(&mut m, "CheckDlgButton", &[h1, 206, 1]), 1);
    assert_eq!(user(&mut m, "IsDlgButtonChecked", &[h1, 206]), 1);

    // Ensure compose_frame draws all four new controls without error.
    m.compose_frame().unwrap();
}

#[test]
fn shell_comctl_comdlg_and_classic_cjk_fallback() {
    let mut m = machine();
    m.trace = true;

    // comctl32.dll
    m.memory.write_u32(DATA, 8).unwrap();
    m.memory.write_u32(DATA + 4, 0xff).unwrap();
    assert_eq!(api(&mut m, "comctl32.dll", "InitCommonControls", &[]), 0);
    assert_eq!(api(&mut m, "comctl32.dll", "#17", &[]), 0);
    assert_eq!(
        api(&mut m, "comctl32.dll", "InitCommonControlsEx", &[DATA]),
        1
    );

    // comdlg32.dll
    m.vfs.mount("C:/notes.txt", b"ok".to_vec());
    m.memory.bytes_mut(DATA, 76).unwrap().fill(0);
    m.memory.write_u32(DATA, 76).unwrap();
    m.memory.write_u32(DATA + 28, TEXT).unwrap();
    m.memory.write(TEXT, b"\0").unwrap();
    assert_eq!(api(&mut m, "comdlg32.dll", "GetOpenFileNameA", &[DATA]), 0);
    assert_eq!(api(&mut m, "comdlg32.dll", "CommDlgExtendedError", &[]), 0);
    m.memory.write(TEXT, b"C:\\notes.txt\0").unwrap();
    assert_eq!(api(&mut m, "comdlg32.dll", "GetOpenFileNameA", &[DATA]), 1);
    assert_eq!(api(&mut m, "comdlg32.dll", "GetSaveFileNameA", &[DATA]), 1);
    assert_eq!(api(&mut m, "comdlg32.dll", "ChooseColorA", &[DATA]), 0);

    // shell32.dll
    assert_eq!(
        api(
            &mut m,
            "shell32.dll",
            "SHGetSpecialFolderPathA",
            &[0, DATA, 0x25, 0]
        ),
        1
    );
    assert_eq!(
        m.memory.string(DATA, false).unwrap(),
        r"C:\WINDOWS\system32"
    );
    assert_eq!(
        api(&mut m, "shell32.dll", "SHGetPathFromIDListA", &[0, DATA]),
        1
    );
    assert_eq!(m.memory.string(DATA, false).unwrap(), r"C:\Users\Default");
    m.memory.write(TEXT, b"https://example.invalid\0").unwrap();
    assert!(
        api(
            &mut m,
            "shell32.dll",
            "ShellExecuteA",
            &[0, 0, TEXT, 0, 0, 1]
        ) > 32
    );
    assert!(m
        .drain_output()
        .iter()
        .any(|o| matches!(o, Output::Trace(s) if s.contains("ShellExecute"))));
    assert_ne!(api(&mut m, "shell32.dll", "ExtractIconA", &[0, TEXT, 0]), 0);
    assert_eq!(api(&mut m, "shell32.dll", "Shell_NotifyIconA", &[0, 0]), 1);
    assert_eq!(api(&mut m, "shell32.dll", "DragAcceptFiles", &[0, 1]), 0);

    // Classic CJK glyph fallback rasterizer
    fn mock_raster(_s: &str, h: u32, _bold: bool) -> Vec<u8> {
        vec![255u8; (h * 11) as usize]
    }
    m.set_font_renderer(mock_raster);
    let proc = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    m.memory.write(proc, &[0x31, 0xc0, 0xc2, 16, 0]).unwrap();
    let utf16: Vec<u8> = "中文\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    m.memory.write(TITLE, &utf16).unwrap();
    m.memory.write_u32(CLASS + 4, proc).unwrap();
    m.memory.write_u32(CLASS + 36, TITLE).unwrap();
    let atom = user(&mut m, "RegisterClassW", &[CLASS]);
    let hwnd = user(
        &mut m,
        "CreateWindowExW",
        &[0, atom, TITLE, 0x10cf0000, 0, 0, 200, 120, 0, 0, 0, 0],
    );
    assert_ne!(hwnd, 0);
    m.compose_frame().unwrap();
    assert!(m.classic.glyphs.contains_key(&'中'));
    assert!(m.classic.glyphs.contains_key(&'文'));
    // Caption text drawn in white on active blue caption bar (x=28, y=28).
    assert_eq!(pixel(&m, 28, 28), [255, 255, 255, 255]);
}

#[test]
fn desktop_resolution_updates_metrics_and_rects() {
    let mut m = machine();
    assert_eq!(m.desktop_size(), (1024, 768));
    m.set_resolution(800, 600).unwrap();
    assert_eq!(m.desktop_size(), (800, 600));
    assert_eq!(user(&mut m, "GetSystemMetrics", &[0]), 800);
    assert_eq!(user(&mut m, "GetSystemMetrics", &[1]), 600);
    assert_eq!(user(&mut m, "GetSystemMetrics", &[16]), 800);
    assert_eq!(user(&mut m, "GetSystemMetrics", &[17]), 600);
    assert_eq!(user(&mut m, "GetSystemMetrics", &[78]), 800);
    assert_eq!(user(&mut m, "GetSystemMetrics", &[79]), 600);
    let hdc = user(&mut m, "GetDC", &[0]);
    assert_eq!(gdi(&mut m, "GetDeviceCaps", &[hdc, 8]), 800);
    assert_eq!(gdi(&mut m, "GetDeviceCaps", &[hdc, 10]), 600);
    let desktop = user(&mut m, "GetDesktopWindow", &[]);
    assert_eq!(user(&mut m, "GetClientRect", &[desktop, DATA]), 1);
    assert_eq!(
        Rect::read(&m.memory, DATA).unwrap(),
        Rect::new(0, 0, 800, 600)
    );
    assert_eq!(user(&mut m, "GetWindowRect", &[desktop, DATA]), 1);
    assert_eq!(
        Rect::read(&m.memory, DATA).unwrap(),
        Rect::new(0, 0, 800, 600)
    );
    assert_eq!(user(&mut m, "SystemParametersInfoA", &[48, 0, DATA, 0]), 1);
    assert_eq!(
        Rect::read(&m.memory, DATA).unwrap(),
        Rect::new(0, 0, 800, 600)
    );
    assert_eq!(user(&mut m, "SystemParametersInfoW", &[48, 0, DATA, 0]), 1);
    assert_eq!(
        Rect::read(&m.memory, DATA).unwrap(),
        Rect::new(0, 0, 800, 600)
    );
    // Clamp out-of-range sizes to safe bounds.
    m.set_resolution(10, 9999).unwrap();
    assert_eq!(m.desktop_size(), (320, 2160));
}

#[test]
fn child_control_subclass_and_wm_user() {
    let (mut m, parent, _, _) = setup_two_windows();
    m.memory.write(DATA, b"BUTTON\0").unwrap();
    m.memory.write(DATA + 16, b"OK\0").unwrap();
    let child = user(
        &mut m,
        "CreateWindowExA",
        &[
            0,
            DATA,
            DATA + 16,
            0x5000_0000,
            10,
            10,
            60,
            20,
            parent,
            7,
            0x400000,
            0,
        ],
    );
    assert!(child >= 0x20000);
    // Unsubclassed WM_USER returns 0 cleanly instead of trapping.
    assert_eq!(user(&mut m, "SendMessageA", &[child, 0x0497, 1, 2]), 0);
    // GWL_USERDATA round-trip on child control.
    assert_eq!(
        user(
            &mut m,
            "SetWindowLongA",
            &[child, (-21i32) as u32, 0xabcd_1234]
        ),
        0
    );
    assert_eq!(
        user(&mut m, "GetWindowLongA", &[child, (-21i32) as u32]),
        0xabcd_1234
    );
    // Subclass child via GWL_WNDPROC (-4); old proc is the synthetic built-in sentinel.
    let sub_proc = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    let call_wp = m.imports.bind("user32.dll", "CallWindowProcA").unwrap();
    // sub_proc(hwnd, msg, wp, lp): if msg == 0x497 return 0x42, else forward via CallWindowProcA(old, ...)
    let old_proc = user(&mut m, "SetWindowLongA", &[child, (-4i32) as u32, sub_proc]);
    assert!((0x7e00_0000..=0x7eff_ffff).contains(&old_proc));
    assert_eq!(
        user(&mut m, "GetWindowLongA", &[child, (-4i32) as u32]),
        sub_proc
    );
    let mut seq = Vec::new();
    // cmp dword ptr [esp+8], 0x497; jne fwd; mov eax, 0x42; ret 16
    seq.extend([0x81, 0x7c, 0x24, 0x08, 0x97, 0x04, 0x00, 0x00]);
    seq.extend([0x75, 0x08]);
    seq.extend([0xb8, 0x42, 0x00, 0x00, 0x00, 0xc2, 0x10, 0x00]);
    // fwd: push [esp+16]; push [esp+16]; push [esp+16]; push [esp+16]; push old_proc; call CallWindowProcA; ret 16
    seq.extend([0xff, 0x74, 0x24, 0x10]);
    seq.extend([0xff, 0x74, 0x24, 0x10]);
    seq.extend([0xff, 0x74, 0x24, 0x10]);
    seq.extend([0xff, 0x74, 0x24, 0x10]);
    seq.push(0x68);
    seq.extend(old_proc.to_le_bytes());
    seq.push(0xb8);
    seq.extend(call_wp.to_le_bytes());
    seq.extend([0xff, 0xd0, 0xc2, 0x10, 0x00]);
    m.memory.write(sub_proc, &seq).unwrap();
    assert_eq!(
        user(&mut m, "SendDlgItemMessageA", &[parent, 7, 0x497, 1, 2]),
        0x42
    );
    assert_eq!(
        user(&mut m, "SendDlgItemMessageW", &[parent, 7, 0x497, 1, 2]),
        0x42
    );
    // Direct SendMessageA(child, 0x497) hits subclass proc.
    let send = m.imports.bind("user32.dll", "SendMessageA").unwrap();
    for (msg, expected) in [(0x0497u32, 0x42u32), (0x000eu32, 2u32)] {
        // 0x000e = WM_GETTEXTLENGTH ("OK" -> 2)
        m.cpu.push(&mut m.memory, 0).unwrap();
        m.cpu.push(&mut m.memory, 0).unwrap();
        m.cpu.push(&mut m.memory, msg).unwrap();
        m.cpu.push(&mut m.memory, child).unwrap();
        m.cpu.push(&mut m.memory, 0x1234).unwrap();
        m.cpu.eip = send;
        for _ in 0..80 {
            m.step().unwrap();
            if m.cpu.eip == 0x1234 {
                break;
            }
        }
        assert_eq!(m.cpu.eip, 0x1234);
        assert_eq!(m.cpu.regs[crate::cpu::EAX], expected);
    }
}

#[test]
fn child_paint_rects_dlgproc_and_transparent_child_dialog() {
    let (mut m, primary, _, _) = setup_two_windows();
    // Paint primary framebuffer red so we can verify WS_CHILD dialog transparency.
    if let Some(front) = m.graphics.front.as_mut() {
        front
            .painter(&mut m.memory, None)
            .unwrap()
            .fill(Rect::xywh(0, 0, 200, 120), 0x0000_00ff);
    }
    let dlg_proc = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    m.memory
        .write(dlg_proc, &[0x31, 0xc0, 0xc2, 16, 0])
        .unwrap();
    // DLGTEMPLATEEX: style=WS_CHILD|WS_VISIBLE|DS_SETFONT (0x50000040), cdit=2
    let tpl = DATA;
    m.memory.bytes_mut(tpl, 128).unwrap().fill(0);
    m.memory.write_u16(tpl, 1).unwrap();
    m.memory.write_u16(tpl + 2, 0xffff).unwrap();
    m.memory.write_u32(tpl + 12, 0x5000_0040).unwrap();
    m.memory.write_u16(tpl + 16, 2).unwrap();
    m.memory.write_u16(tpl + 22, 120).unwrap();
    m.memory.write_u16(tpl + 24, 80).unwrap();
    // menu, class, title = 0 (u16 each -> offset 32), DS_SETFONT -> point/weight/it/cs (6 bytes) + font NUL (2 bytes) = 40
    let mut off = tpl + 40;
    // [0] owner-draw BUTTON (cls=#128, BS_OWNERDRAW=0x0b, WS_CHILD|WS_VISIBLE)
    m.memory.write_u32(off + 8, 0x5000_000b).unwrap();
    m.memory.write_u16(off + 12, 20).unwrap();
    m.memory.write_u16(off + 14, 15).unwrap();
    m.memory.write_u16(off + 16, 40).unwrap();
    m.memory.write_u16(off + 18, 12).unwrap();
    m.memory.write_u32(off + 20, 1001).unwrap();
    m.memory.write_u16(off + 24, 0xffff).unwrap();
    m.memory.write_u16(off + 26, 128).unwrap();
    off += 32; // title u16(0) + extra u16(0)
               // [1] STATIC control (cls=#130, WS_CHILD|WS_VISIBLE)
    m.memory.write_u32(off + 8, 0x5000_0000).unwrap();
    m.memory.write_u16(off + 12, 4).unwrap();
    m.memory.write_u16(off + 14, 4).unwrap();
    m.memory.write_u16(off + 16, 50).unwrap();
    m.memory.write_u16(off + 18, 20).unwrap();
    m.memory.write_u32(off + 20, 1002).unwrap();
    m.memory.write_u16(off + 24, 0xffff).unwrap();
    m.memory.write_u16(off + 26, 130).unwrap();
    let hdlg = user(
        &mut m,
        "CreateDialogIndirectParamA",
        &[0x400000, tpl, primary, dlg_proc, 0],
    );
    assert!(hdlg >= 0x10000 && hdlg != primary);
    // DWL_DLGPROC (4) must hold dlg_proc.
    assert_eq!(user(&mut m, "GetWindowLongA", &[hdlg, 4]), dlg_proc);
    // Verify DRAWITEMSTRUCT.rcItem is in button-local (0,0,w,h) coordinates.
    let dis_msg = m
        .gui
        .queue
        .iter()
        .find(|msg| msg.fields[0] == hdlg && msg.fields[1] == 0x2b)
        .expect("WM_DRAWITEM queued");
    let rc_item = Rect::read(&m.memory, dis_msg.fields[3] + 28).unwrap();
    let btn = user(&mut m, "GetDlgItem", &[hdlg, 1001]);
    let st = user(&mut m, "GetDlgItem", &[hdlg, 1002]);
    assert_eq!((rc_item.left, rc_item.top), (0, 0));
    assert!(rc_item.w() > 0 && rc_item.h() > 0);
    // Resize WS_CHILD dialog and subclass STATIC control; primary red must show through!
    assert_eq!(user(&mut m, "MoveWindow", &[hdlg, 0, 0, 200, 120, 0]), 1);
    user(&mut m, "SetWindowLongA", &[st, (-4i32) as u32, dlg_proc]);
    m.compose_frame().unwrap();
    let (ox, oy) = m.client_origin();
    assert_eq!(
        pixel(&m, (ox + 10) as usize, (oy + 10) as usize),
        [255, 0, 0, 255]
    );
    // Child GetUpdateRect / ValidateRect / InvalidateRect / BeginPaint cycle.
    let rc = TEXT;
    assert_eq!(user(&mut m, "GetUpdateRect", &[st, rc, 0]), 1);
    assert!(!Rect::read(&m.memory, rc).unwrap().empty());
    assert_eq!(user(&mut m, "ValidateRect", &[st, 0]), 1);
    assert_eq!(user(&mut m, "GetUpdateRect", &[st, rc, 0]), 0);
    Rect::new(2, 3, 12, 13).write(&mut m.memory, rc).unwrap();
    assert_eq!(user(&mut m, "InvalidateRect", &[st, rc, 0]), 1);
    assert_eq!(user(&mut m, "GetUpdateRect", &[st, rc, 0]), 1);
    assert_eq!(Rect::read(&m.memory, rc).unwrap(), Rect::new(2, 3, 12, 13));
    let ps = TEXT + 32;
    let dc = user(&mut m, "BeginPaint", &[st, ps]);
    assert_ne!(dc, 0);
    assert_eq!(
        Rect::read(&m.memory, ps + 8).unwrap(),
        Rect::new(2, 3, 12, 13)
    );
    assert_eq!(user(&mut m, "EndPaint", &[st, ps]), 1);
    assert_eq!(user(&mut m, "GetUpdateRect", &[st, rc, 0]), 0);
    assert_ne!(btn, 0);
}

#[test]
fn fixed_desktop_recomposes_without_rescaling_clients() {
    let (mut m, primary, secondary, _) = setup_two_windows();
    let client = m.gui.window(primary).unwrap().bounds;
    let origin = m.client_origin();
    let compact = m.framebuffer().map(|(w, h, _)| (w, h));
    let caption = pixel(&m, 24, 24);
    m.gui.queue.clear();
    for (w, h) in [(1280, 720), (800, 600), (1920, 1080)] {
        m.set_resolution(w, h).unwrap();
        let (fw, fh, rgba) = m.framebuffer().unwrap();
        assert_eq!((fw, fh), (w as u32, h as u32));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert_eq!(
            pixel(&m, w as usize - 1, h as usize - 1),
            [58, 110, 165, 255]
        );
        assert_eq!(pixel(&m, 24, 24), caption);
        assert_eq!(m.take_dirty_rect(), Some([0, 0, fw, fh]));
        assert_eq!(m.gui.window(primary).unwrap().bounds, client);
        for hwnd in [primary, secondary] {
            let msg = m.gui.queue.pop_front().unwrap();
            assert_eq!(msg.fields, [hwnd, WM_DISPLAYCHANGE, 32, fw | (fh << 16)]);
        }
    }
    m.post_pointer(WM_LBUTTONDOWN, 1, origin.0 + 3, origin.1 + 4)
        .unwrap();
    assert_eq!(
        m.gui.queue.pop_front().unwrap().fields,
        [primary, WM_LBUTTONDOWN, 1, 3 | (4 << 16)]
    );
    m.set_auto_resolution().unwrap();
    assert_eq!(m.framebuffer().map(|(w, h, _)| (w, h)), compact);
}

#[test]
fn devmode_ansi_unicode_validation_test_and_restore() {
    let (mut m, _, _, _) = setup_two_windows();
    m.set_resolution(1280, 720).unwrap();
    m.gui.queue.clear();
    for (name, offset) in [("EnumDisplaySettingsA", 32), ("EnumDisplaySettingsW", 64)] {
        let bits = offset * 2 + 40;
        let size = bits + 52;
        m.memory.write_u16(DATA + offset + 4, size as u16).unwrap();
        m.memory.write_u32(DATA + size, 0xdeadbeef).unwrap();
        assert_eq!(user(&mut m, name, &[0, u32::MAX, DATA]), 1);
        assert_eq!(
            m.memory.string(DATA, offset == 64).unwrap(),
            r"\\.\DISPLAY1"
        );
        assert_eq!(m.memory.read_u32(DATA + bits + 4).unwrap(), 1280);
        assert_eq!(m.memory.read_u32(DATA + bits + 8).unwrap(), 720);
        assert_eq!(m.memory.read_u32(DATA + bits + 16).unwrap(), 60);
        assert_eq!(m.memory.read_u32(DATA + size).unwrap(), 0xdeadbeef);
        assert_eq!(user(&mut m, name, &[0, 0x4000, DATA]), 0);
    }
    assert_eq!(user(&mut m, "EnumDisplaySettingsExW", &[0, 1, DATA, 0]), 1);
    m.memory.write_u32(DATA + 168, 16).unwrap();
    assert_eq!(user(&mut m, "ChangeDisplaySettingsW", &[DATA, 2]), 0);
    assert_eq!(m.desktop_size(), (1280, 720));
    assert!(m.gui.queue.is_empty());
    assert_eq!(
        user(&mut m, "ChangeDisplaySettingsExW", &[0, DATA, 0, 4, 0]),
        0
    );
    assert_eq!(m.desktop_size(), (800, 600));
    assert_eq!(m.framebuffer().map(|(w, h, _)| (w, h)), Some((800, 600)));
    assert_eq!(gdi(&mut m, "GetDeviceCaps", &[0, 12]), 16);
    assert_eq!(gdi(&mut m, "GetDeviceCaps", &[0, 118]), 800);
    m.memory.write_u32(DATA + 172, 9999).unwrap();
    assert_eq!(
        user(&mut m, "ChangeDisplaySettingsW", &[DATA, 0]),
        (-2i32) as u32
    );
    assert_eq!(
        user(&mut m, "ChangeDisplaySettingsW", &[0xffff_fff0, 0]),
        (-5i32) as u32
    );
    assert_eq!(m.desktop_size(), (800, 600));
    assert_eq!(user(&mut m, "ChangeDisplaySettingsA", &[0, 0]), 0);
    assert_eq!(m.desktop_size(), (1280, 720));
    assert_eq!(gdi(&mut m, "GetDeviceCaps", &[0, 12]), 32);
}

#[test]
fn destroying_a_window_retires_child_input_and_timers() {
    let (mut m, main, dlg, _) = setup_two_windows();
    let create = |m: &mut Machine, id| {
        user(
            m,
            "CreateWindowExA",
            &[0, 0x80, 0, 0x50000000, 0, 0, 40, 20, dlg, id, 0, 0],
        )
    };
    let a = create(&mut m, 1);
    let b = create(&mut m, 2);
    for hwnd in [main, dlg, a, b] {
        assert_eq!(user(&mut m, "SetTimer", &[hwnd, 7, 15, 0]), 7);
    }
    m.gui.queue.clear();
    m.advance_time(16);
    assert_eq!(user(&mut m, "SetCapture", &[a]), 0);
    user(&mut m, "DestroyWindow", &[a]);
    assert_eq!(user(&mut m, "GetCapture", &[]), 0);
    assert!(!m.gui.timers.contains_key(&(a, 7)));
    assert!(!m.gui.queue.iter().any(|msg| msg.fields[0] == a));
    assert!(m.gui.timers.contains_key(&(b, 7)));
    user(&mut m, "SetFocus", &[b]);
    user(&mut m, "SetCapture", &[b]);
    user(&mut m, "DestroyWindow", &[dlg]);
    m.advance_time(20);
    assert_eq!(user(&mut m, "GetCapture", &[]), 0);
    assert_eq!(user(&mut m, "IsWindow", &[b]), 0);
    assert_eq!(m.classic.focus, None);
    assert_eq!(m.gui.timers.len(), 1);
    assert_eq!(m.gui.queue.len(), 1);
    assert_eq!(m.gui.queue[0].fields, [main, WM_TIMER, 7, 0]);
}

fn method(m: &mut Machine, object: u32, slot: u32, args: &[u32]) {
    let table = m.memory.read_u32(object).unwrap();
    let addr = m.memory.read_u32(table + slot * 4).unwrap();
    let mut params = vec![object];
    params.extend_from_slice(args);
    m.call_guest(addr, &params, Abi::Stdcall).unwrap();
    assert_eq!(m.run_slice(128).unwrap(), State::CallbackReturned(0));
}

#[test]
fn directdraw_exclusive_popup_tracks_the_primary_before_first_lock() {
    let (mut m, main, child, _) = setup_two_windows();
    user(&mut m, "DestroyWindow", &[child]);
    user(&mut m, "DestroyWindow", &[main]);
    m.set_resolution(1920, 1080).unwrap();
    let popup = user(
        &mut m,
        "CreateWindowExA",
        &[0, TITLE, TEXT, 0x82000000, 0, 0, 1920, 1080, 0, 0, 0, 0],
    );
    assert!(m.gui.is_primary(popup));
    assert_eq!(
        api(&mut m, "ddraw.dll", "DirectDrawCreate", &[0, DATA, 0]),
        0
    );
    let dd = m.memory.read_u32(DATA).unwrap();
    let check = |m: &mut Machine, w, h| {
        for name in ["GetClientRect", "GetWindowRect"] {
            assert_eq!(user(m, name, &[popup, DATA]), 1);
            assert_eq!(Rect::read(&m.memory, DATA).unwrap(), Rect::xywh(0, 0, w, h));
        }
        assert_eq!(user(m, "ClientToScreen", &[popup, DATA]), 1);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), 0);
        assert_eq!(m.memory.read_u32(DATA + 4).unwrap(), 0);
    };
    check(&mut m, 1920, 1080);
    method(&mut m, dd, 20, &[popup, 0x11]);
    method(&mut m, dd, 21, &[1024, 768, 16]);
    check(&mut m, 1024, 768);
    method(&mut m, dd, 21, &[800, 600, 16]);
    check(&mut m, 800, 600);
    method(&mut m, dd, 19, &[]);
    check(&mut m, 1920, 1080);
    // Switching out of exclusive mode also restores a smaller original window.
    user(&mut m, "MoveWindow", &[popup, 0, 0, 720, 480, 0]);
    method(&mut m, dd, 20, &[popup, 0x11]);
    method(&mut m, dd, 21, &[1024, 768, 16]);
    check(&mut m, 1024, 768);
    method(&mut m, dd, 20, &[popup, 8]);
    check(&mut m, 720, 480);
    // Normal cooperative mode must leave the popup alone.
    method(&mut m, dd, 21, &[640, 480, 16]);
    check(&mut m, 720, 480);
}

#[test]
fn listbox_original_proc_handles_empty_lists_and_scrolled_rows() {
    let (mut m, main, _, _) = setup_two_windows();
    let list = user(
        &mut m,
        "CreateWindowExA",
        &[0, 0x83, 0, 0x50000151, 10, 10, 120, 38, main, 42, 0, 0],
    );
    let old = user(&mut m, "GetWindowLongA", &[list, (-4i32) as u32]);
    let msg = |m: &mut Machine, id, wp, lp| user(m, "CallWindowProcA", &[old, list, id, wp, lp]);
    // RA2 measures an empty fixed-height list and changes the height for all rows.
    assert_eq!(msg(&mut m, 0x1a1, 0, 0), 14);
    assert_eq!(msg(&mut m, 0x1a0, u32::MAX, 19), 0);
    assert_eq!(msg(&mut m, 0x1a0, 0, 256), u32::MAX);
    assert_eq!(msg(&mut m, 0x1a1, 0, 0), 19);
    assert_eq!(msg(&mut m, 0x198, 0, DATA), u32::MAX);
    for i in 0..4 {
        assert_eq!(msg(&mut m, 0x180, 0, TEXT), i);
    }
    assert_eq!(msg(&mut m, 0x197, 3, 0), 0);
    assert_eq!(msg(&mut m, 0x18e, 0, 0), 2);
    assert_eq!(msg(&mut m, 0x198, 1, DATA), 0);
    assert_eq!(
        Rect::read(&m.memory, DATA).unwrap(),
        Rect::xywh(0, -19, 120, 19)
    );
    msg(&mut m, WM_LBUTTONDOWN, 1, (24 << 16) | 5);
    assert_eq!(msg(&mut m, 0x188, 0, 0), 3);
    msg(&mut m, 0x184, 0, 0);
    assert_eq!(msg(&mut m, 0x18e, 0, 0), 0);
    assert_eq!(msg(&mut m, 0x1a1, 0, 0), 19);
}

#[test]
fn listbox_variable_heights_follow_their_items() {
    let (mut m, main, _, _) = setup_two_windows();
    let list = user(
        &mut m,
        "CreateWindowExA",
        &[0, 0x83, 0, 0x50000061, 10, 10, 120, 60, main, 42, 0, 0],
    );
    let msg = |m: &mut Machine, id, wp, lp| user(m, "SendMessageA", &[list, id, wp, lp]);
    assert_eq!(msg(&mut m, 0x1a1, 0, 0), u32::MAX);
    msg(&mut m, 0x180, 0, TEXT);
    assert_eq!(msg(&mut m, 0x1a0, 0, 30), 0);
    assert_eq!(msg(&mut m, 0x1a0, 1, 30), u32::MAX);
    msg(&mut m, 0x181, 0, TITLE);
    assert_eq!(msg(&mut m, 0x1a1, 1, 0), 30);
    assert_eq!(msg(&mut m, 0x198, 1, DATA), 0);
    assert_eq!(
        Rect::read(&m.memory, DATA).unwrap(),
        Rect::xywh(0, 14, 120, 30)
    );
    msg(&mut m, 0x182, 0, 0);
    assert_eq!(msg(&mut m, 0x1a1, 0, 0), 30);
    assert_eq!(msg(&mut m, 0x1a1, 1, 0), u32::MAX);
}

#[test]
fn directdraw_dialog_dispatches_to_subclass_and_preserves_screen_coordinates() {
    let (mut m, main, dlg, proc) = setup_two_windows();
    let before = m.gui.window(main).unwrap().outer;
    assert_eq!(
        api(&mut m, "ddraw.dll", "DirectDrawCreateEx", &[0, DATA, 0, 0]),
        0
    );
    let dd = m.memory.read_u32(DATA).unwrap();
    method(&mut m, dd, 20, &[main, 0x11]);
    method(&mut m, dd, 21, &[640, 480, 16, 60, 0]);
    assert_eq!(m.gui.window(main).unwrap().outer, before);
    m.memory.bytes_mut(DATA, 124).unwrap().fill(0);
    m.memory.write_u32(DATA, 124).unwrap();
    m.memory.write_u32(DATA + 4, 1).unwrap();
    m.memory.write_u32(DATA + 104, 0x200).unwrap();
    method(&mut m, dd, 6, &[DATA, DATA + 128, 0]);
    let primary = m.memory.read_u32(DATA + 128).unwrap();
    method(&mut m, primary, 25, &[0, DATA, 0, 0]);
    method(&mut m, primary, 32, &[0]);
    assert!(m.direct_primary());

    // Chain the real guest WNDPROC into CallWindowProcA with the saved
    // button procedure, preserving the return address and original arguments.
    let btn = user(
        &mut m,
        "CreateWindowExA",
        &[0, 0x80, 0, 0x5000000b, 10, 12, 64, 20, dlg, 42, 0, 0],
    );
    let hook = proc + 64;
    let old = user(&mut m, "SetWindowLongA", &[btn, (-4i32) as u32, hook]);
    let call_prev = m.imports.bind("user32.dll", "CallWindowProcA").unwrap();
    let mut code = vec![0x5a, 0x68]; // pop edx, push old
    code.extend_from_slice(&old.to_le_bytes());
    code.extend_from_slice(&[0x52, 0xb8]); // push edx, mov eax, call_prev
    code.extend_from_slice(&call_prev.to_le_bytes());
    code.extend_from_slice(&[0xff, 0xe0]); // jmp eax
    m.memory.write(hook, &code).unwrap();
    m.gui.queue.clear();
    let area = crate::classic::secondary_rects(m.gui.window(dlg).unwrap()).2;
    let (x, y) = (area.left + 10, area.top + 12);
    let mouse = |m: &mut Machine, id, dx: i32| {
        assert!(m
            .post_pointer(id, u32::from(id == WM_LBUTTONDOWN), x + dx, y + 5)
            .unwrap());
        assert_eq!(user(m, "GetMessageA", &[MSG, btn, id, id]), 1);
        assert_eq!(
            m.memory.read_u32(MSG + 12).unwrap(),
            (5 << 16) | dx as u16 as u32
        );
        assert_eq!(m.memory.read_u32(MSG + 20).unwrap(), (x + dx) as u32);
        assert_eq!(user(m, "GetCursorPos", &[DATA]), 1);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), (x + dx) as u32);
        assert_eq!(user(m, "DispatchMessageA", &[MSG]), 0);
    };
    mouse(&mut m, WM_LBUTTONDOWN, 3);
    assert_eq!(user(&mut m, "GetCapture", &[]), btn);
    mouse(&mut m, WM_MOUSEMOVE, -20);
    mouse(&mut m, WM_LBUTTONUP, -20);
    assert!(m.gui.queue.is_empty());
    assert_eq!(user(&mut m, "GetCapture", &[]), 0);
    mouse(&mut m, WM_LBUTTONDOWN, 7);
    mouse(&mut m, WM_LBUTTONUP, 7);
    assert_eq!(
        m.gui.queue.pop_front().unwrap().fields,
        [dlg, 0x111, 42, btn]
    );
    assert!(m.gui.queue.is_empty());

    // A paint pass of 40k guest instructions must not continuously retrigger
    // a 15 ms timer. Single stepping and a block slice share the same clock.
    user(&mut m, "SetTimer", &[btn, 1, 15, 0]);
    m.memory.write(hook, &[0xeb, 0xfe]).unwrap();
    m.cpu.eip = hook;
    let start = m.clock_us;
    let steps = m.steps;
    for _ in 0..257 {
        m.step().unwrap();
    }
    assert_eq!(m.run_slice(40000).unwrap(), State::Running);
    assert_eq!(m.clock_us - start, (steps + 40257) / 256 - steps / 256);
    m.advance_time(0);
    assert!(m.gui.queue.is_empty());
    m.advance_time(15);
    assert_eq!(m.gui.queue[0].fields, [btn, WM_TIMER, 1, 0]);
}

#[test]
fn registered_child_receives_creation_parameter_paint_input_and_destroy() {
    let (mut m, _, parent, proc) = setup_two_windows();
    let hook = proc + 64;
    // Remember the message, and lpCreateParams on WM_CREATE.
    let mut code = vec![0x8b, 0x44, 0x24, 8, 0xa3];
    code.extend_from_slice(&DATA.to_le_bytes());
    code.extend_from_slice(&[0x83, 0xf8, 1, 0x75, 11, 0x8b, 0x44, 0x24, 16, 0x8b, 0, 0xa3]);
    code.extend_from_slice(&(DATA + 4).to_le_bytes());
    code.extend_from_slice(&[0x31, 0xc0, 0xc2, 16, 0]);
    m.memory.write(hook, &code).unwrap();
    m.memory.write_u32(CLASS + 4, hook).unwrap();
    m.memory.write_u32(CLASS + 36, TEXT).unwrap();
    let atom = user(&mut m, "RegisterClassA", &[CLASS]);
    for class in [TEXT, atom] {
        m.gui.queue.clear();
        let h = user(
            &mut m,
            "CreateWindowExA",
            &[
                0, class, 0, 0x40000000, 1, 1, 40, 30, parent, 8, 0, 0x11223344,
            ],
        );
        assert_ne!(h, 0);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), WM_CREATE);
        assert_eq!(m.memory.read_u32(DATA + 4).unwrap(), 0x11223344);
        assert_eq!(user(&mut m, "GetClassNameA", &[h, PS, 100]), 8);
        assert_eq!(m.memory.string(PS, false).unwrap(), "ChildWin");
        assert_eq!(user(&mut m, "GetWindowLongA", &[h, (-4i32) as u32]), hook);
        user(&mut m, "ShowWindow", &[h, 1]);
        assert_eq!(user(&mut m, "GetMessageA", &[MSG, h, 0, 0]), 1);
        user(&mut m, "DispatchMessageA", &[MSG]);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), WM_PAINT);
        user(&mut m, "SendMessageA", &[h, WM_LBUTTONDOWN, 1, 0]);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), WM_LBUTTONDOWN);
        assert_eq!(user(&mut m, "DestroyWindow", &[h]), 1);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), WM_DESTROY);
        assert_eq!(user(&mut m, "IsWindow", &[h]), 0);
        assert_eq!(user(&mut m, "BringWindowToTop", &[h]), 0);
        assert_eq!(user(&mut m, "GetWindowRect", &[h, DATA]), 0);
        assert_eq!(call(&mut m, "GetLastError", &[]), 1400);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), WM_DESTROY);
    }
}

#[test]
fn decorative_static_passes_clicks_to_the_dialog_but_notify_static_is_clickable() {
    let (mut m, _, dlg, hook) = setup_two_windows();
    let frame = user(
        &mut m,
        "CreateWindowExA",
        &[0, 0x82, 0, 0x50000007, 10, 10, 100, 64, dlg, 17, 0, 0],
    );
    let old = user(&mut m, "SetWindowLongA", &[frame, (-4i32) as u32, hook]);
    let area = crate::classic::secondary_rects(m.gui.window(dlg).unwrap()).2;
    m.gui.queue.clear();
    for id in [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP] {
        assert!(m
            .post_pointer(id, 0, area.left + 25, area.top + 30)
            .unwrap());
        assert_eq!(
            m.gui.queue.pop_front().unwrap().fields,
            [dlg, id, 0, (30 << 16) | 25]
        );
    }
    user(&mut m, "SetWindowLongA", &[frame, (-4i32) as u32, old]);
    user(
        &mut m,
        "SetWindowLongA",
        &[frame, (-16i32) as u32, 0x50000107],
    );
    m.gui.queue.clear();
    for (id, code) in [(WM_LBUTTONDOWN, 0), (WM_LBUTTONDBLCLK, 1)] {
        assert!(m
            .post_pointer(id, 1, area.left + 25, area.top + 30)
            .unwrap());
        assert_eq!(user(&mut m, "GetMessageA", &[MSG, frame, id, id]), 1);
        assert_eq!(m.memory.read_u32(MSG + 12).unwrap(), (20 << 16) | 15);
        user(&mut m, "DispatchMessageA", &[MSG]);
        assert_eq!(
            m.gui.queue.pop_front().unwrap().fields,
            [dlg, 0x111, (code << 16) | 17, frame]
        );
    }
}

#[test]
fn mouse_buttons_capture_double_click_wheel_and_focus_loss() {
    let (mut m, primary, dlg, _) = setup_two_windows();
    let area = crate::classic::secondary_rects(m.gui.window(dlg).unwrap()).2;
    let (x, y) = (area.left + 3, area.top + 7);
    m.gui.queue.clear();
    for (down, up, vk, wp) in [
        (WM_RBUTTONDOWN, WM_RBUTTONUP, 2, 2),
        (WM_MBUTTONDOWN, WM_MBUTTONUP, 4, 16),
        (WM_XBUTTONDOWN, WM_XBUTTONUP, 5, 0x10020),
        (WM_XBUTTONDOWN, WM_XBUTTONUP, 6, 0x20040),
    ] {
        assert!(m.post_pointer(down, wp, x, y).unwrap());
        assert_eq!(user(&mut m, "GetAsyncKeyState", &[vk]), 0xffff8000);
        assert_eq!(
            m.gui.queue.pop_front().unwrap().fields,
            [dlg, down, wp, (7 << 16) | 3]
        );
        user(&mut m, "SetCapture", &[dlg]);
        assert!(m
            .post_pointer(up, wp & 0xffff0000, area.left - 12, y)
            .unwrap());
        assert_eq!(
            m.gui.queue.pop_front().unwrap().fields,
            [dlg, up, wp & 0xffff0000, (7 << 16) | 0xfff4]
        );
        assert_eq!(user(&mut m, "GetKeyState", &[vk]), 0);
        user(&mut m, "ReleaseCapture", &[]);
    }
    for (style, expected) in [(0, WM_RBUTTONDOWN), (8, WM_RBUTTONDBLCLK)] {
        m.gui.window_mut(dlg).unwrap().class_style = style;
        for id in [WM_RBUTTONDOWN, WM_RBUTTONUP, WM_RBUTTONDBLCLK] {
            assert!(m.post_pointer(id, 0, x, y).unwrap());
            let msg = m.gui.queue.pop_front().unwrap();
            assert_eq!(
                msg.fields[1],
                if id == WM_RBUTTONDBLCLK { expected } else { id }
            );
        }
        m.set_window_active(false);
        assert_eq!(user(&mut m, "GetAsyncKeyState", &[2]), 0);
        m.set_window_active(true);
    }
    let screen = x as u32 | ((y as u32) << 16);
    assert_eq!(user(&mut m, "SetCursorPos", &[x as u32, y as u32]), 1);
    assert_eq!(m.take_cursor_warp(), Some(screen));
    assert_eq!(m.take_cursor_warp(), None);
    user(&mut m, "GetCursorPos", &[DATA]);
    assert_eq!(m.memory.read_u32(DATA).unwrap(), x as u32);
    assert_eq!(m.memory.read_u32(DATA + 4).unwrap(), y as u32);
    for id in [WM_MOUSEWHEEL, WM_MOUSEHWHEEL] {
        let wp = 0xff88000c;
        assert!(m.post_pointer(id, wp, x, y).unwrap());
        assert_eq!(m.gui.queue.front().unwrap().fields, [dlg, id, wp, screen]);
        assert!(m.post_pointer(WM_MOUSEMOVE, 0, x + 5, y).unwrap());
        assert_eq!(user(&mut m, "GetMessageA", &[MSG, dlg, id, id]), 1);
        assert_eq!(user(&mut m, "GetMessagePos", &[]), screen);
        user(&mut m, "GetCursorPos", &[DATA]);
        assert_eq!(m.memory.read_u32(DATA).unwrap(), (x + 5) as u32);
        m.gui.queue.clear();
    }
    let client = m.classic.client();
    assert!(m
        .post_pointer(WM_MBUTTONDOWN, 16, client.left + 2, client.top + 4)
        .unwrap());
    assert_eq!(
        m.gui.queue.pop_front().unwrap().fields,
        [primary, WM_MBUTTONDOWN, 16, (4 << 16) | 2]
    );
}

#[test]
fn enum_windows_includes_owned_windows_and_stops_on_false() {
    let (mut m, first, second, proc) = setup_two_windows();
    let callback = proc + 128;
    // Count callbacks through lParam and sum HWNDs, then return TRUE.
    m.memory
        .write(
            callback,
            &[
                0x8b, 0x54, 0x24, 8, 0xff, 0x02, 0x8b, 0x44, 0x24, 4, 0x01, 0x42, 4, 0xb8, 1, 0, 0,
                0, 0xc2, 8, 0,
            ],
        )
        .unwrap();
    assert_eq!(user(&mut m, "EnumWindows", &[callback, DATA]), 1);
    assert_eq!(m.memory.read_u32(DATA).unwrap(), 2);
    assert_eq!(m.memory.read_u32(DATA + 4).unwrap(), first + second);
    m.memory.write_u8(callback + 14, 0).unwrap();
    assert_eq!(user(&mut m, "EnumWindows", &[callback, DATA]), 0);
    assert_eq!(m.memory.read_u32(DATA).unwrap(), 3);
    assert!(m.win.window_enums.is_empty());
}

#[test]
fn font_enumeration_calls_guest_and_gray_glyphs_have_padded_rows() {
    let mut m = machine();
    let dc = gdi(&mut m, "CreateCompatibleDC", &[0]);
    let proc = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // Return the first byte of lfFaceName plus the guest's lParam.
    m.memory
        .write(
            proc,
            &[
                0x8b, 0x44, 0x24, 4, 0x0f, 0xb6, 0x40, 28, 0x03, 0x44, 0x24, 16, 0xc2, 16, 0,
            ],
        )
        .unwrap();
    m.memory.write_u32(DATA, 12).unwrap();
    m.memory.write(DATA + 28, b"Test\0").unwrap();
    assert_eq!(
        gdi(&mut m, "EnumFontFamiliesExA", &[dc, DATA, proc, 5, 0]),
        u32::from(b'T') + 5
    );
    let font = gdi(&mut m, "CreateFontIndirectA", &[DATA]);
    gdi(&mut m, "SelectObject", &[dc, font]);
    m.set_font_renderer(|_, height, _| [0, 128, 255].repeat(height as usize));
    assert_eq!(gdi(&mut m, "GetCharABCWidthsW", &[dc, 65, 65, MSG]), 1);
    assert_eq!(m.memory.read_u32(MSG + 4).unwrap(), 3);
    m.memory.write_u32(PS, 1 << 16).unwrap();
    m.memory.write_u32(PS + 12, 1 << 16).unwrap();
    assert_eq!(
        gdi(&mut m, "GetGlyphOutlineA", &[dc, 65, 6, MSG, 0, 0, PS]),
        48
    );
    assert_eq!(m.memory.read_u32(MSG + 4).unwrap(), 12);
    m.memory.write_u32(TEXT, 0xaabbccdd).unwrap();
    assert_eq!(
        gdi(&mut m, "GetGlyphOutlineA", &[dc, 65, 6, MSG, 47, TEXT, PS]),
        u32::MAX
    );
    assert_eq!(m.memory.read_u32(TEXT).unwrap(), 0xaabbccdd);
    assert_eq!(
        gdi(&mut m, "GetGlyphOutlineA", &[dc, 65, 6, MSG, 48, TEXT, PS]),
        48
    );
    assert_eq!(m.memory.bytes(TEXT, 48).unwrap(), [0, 32, 64, 0].repeat(12));
}

#[test]
fn font_resource_probes_reject_missing_and_invalid_guest_files() {
    let mut m = machine();
    m.memory.write(DATA, b"C:/test.ttf\0").unwrap();
    assert_eq!(gdi(&mut m, "AddFontResourceA", &[DATA]), 0);
    m.vfs.mount("C:/test.ttf", b"not a font".to_vec());
    assert_eq!(gdi(&mut m, "AddFontResourceExA", &[DATA, 0x10, 0]), 0);
    assert_eq!(gdi(&mut m, "RemoveFontResourceA", &[DATA]), 0);
    assert!(m.graphics.fonts.is_empty());
}
