use super::{call, machine};
use crate::{bridge::Abi, gui::*, Machine, Output, State, Yield};

const CLASS: u32 = 0x16000;
const TITLE: u32 = 0x16100;
const MSG: u32 = 0x16200;
const PS: u32 = 0x16300;
const DATA: u32 = 0x16400;

#[test]
fn class_layouts_resources_and_nonblocking_message_boxes() {
    let mut m = machine();
    m.memory.write(CLASS + 4, &m.entry.to_le_bytes()).unwrap();
    m.memory.write_u32(CLASS + 36, TITLE).unwrap();
    let utf16: Vec<u8> = "窗口\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    m.memory.write(TITLE, &utf16).unwrap();
    assert_ne!(user(&mut m, "RegisterClassW", &[CLASS]), 0);
    m.memory.write_u32(CLASS, 48).unwrap();
    m.memory.write_u32(CLASS + 8, m.entry).unwrap();
    m.memory.write_u32(CLASS + 40, DATA).unwrap();
    m.memory.write(DATA, b"Sample\0").unwrap();
    assert_ne!(user(&mut m, "RegisterClassExA", &[CLASS]), 0);
    assert_eq!(user(&mut m, "GetSystemMetrics", &[0]), 1024);
    for kind in ["LoadIcon", "LoadCursor"] {
        let a = user(&mut m, &format!("{kind}A"), &[0, 32512]);
        assert_ne!(a, 0);
        assert_eq!(user(&mut m, &format!("{kind}W"), &[0, 32512]), a);
    }
    for (name, ptr, flags, expected) in [("MessageBoxW", TITLE, 0, 1), ("MessageBoxA", DATA, 4, 6)]
    {
        start(&mut m, "user32.dll", name, &[0, ptr, ptr, flags]);
        assert_eq!(m.run_slice(10).unwrap(), State::Yield(Yield::Message));
        assert!(m.framebuffer().is_some());
        assert!(m.drain_output().is_empty());
        m.post_input(WM_KEYDOWN, 13, 1);
        assert_eq!(m.run_slice(10).unwrap(), State::CallbackReturned(expected));
        assert!(m.framebuffer().is_none());
    }
}

fn start(m: &mut Machine, dll: &str, name: &str, args: &[u32]) {
    let thunk = m.imports.bind(dll, name).unwrap();
    m.call_guest(thunk, args, Abi::Stdcall).unwrap();
}

fn api(m: &mut Machine, dll: &str, name: &str, args: &[u32]) -> u32 {
    let before = m.cpu.snapshot();
    start(m, dll, name, args);
    let result = m.run_slice(64).unwrap();
    assert_eq!(m.cpu.snapshot(), before, "{name}");
    let State::CallbackReturned(v) = result else {
        panic!("{name} yielded {result:?}")
    };
    v
}
fn user(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    api(m, "user32.dll", name, args)
}
fn gdi(m: &mut Machine, name: &str, args: &[u32]) -> u32 {
    api(m, "gdi32.dll", name, args)
}

fn window() -> (Machine, u32) {
    let mut m = machine();
    let proc = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // Return uMsg from a four-argument stdcall WndProc.
    m.memory
        .write(proc, &[0x8b, 0x44, 0x24, 8, 0xc2, 16, 0])
        .unwrap();
    m.memory.write(TITLE, b"Test\0").unwrap();
    m.memory.write_u32(CLASS + 4, proc).unwrap();
    m.memory.write_u32(CLASS + 36, TITLE).unwrap();
    let atom = user(&mut m, "RegisterClassA", &[CLASS]);
    let hwnd = user(
        &mut m,
        "CreateWindowExA",
        &[0, atom, TITLE, 0, 0, 0, 32, 32, 0, 0, 0, 0],
    );
    assert_ne!(hwnd, 0);
    assert_eq!(user(&mut m, "ShowWindow", &[hwnd, 1]), 0);
    assert_eq!(m.window_title(), Some("Test"));
    assert_eq!(user(&mut m, "GetMessageA", &[MSG, 0, 0, 0]), 1);
    assert_eq!(user(&mut m, "DispatchMessageA", &[MSG]), WM_PAINT);
    let dc = user(&mut m, "BeginPaint", &[hwnd, PS]);
    assert_eq!(m.memory.read_u32(PS).unwrap(), dc);
    assert_eq!(user(&mut m, "EndPaint", &[hwnd, PS]), 1);
    assert_eq!(m.take_dirty_rect(), Some([0, 0, 32, 32]));
    (m, hwnd)
}

#[test]
fn filtered_get_waits_once_peek_yields_and_quit_bypasses_filter() {
    let (mut m, h) = window();
    m.trace = true;
    let regs = m.cpu.snapshot();
    start(
        &mut m,
        "user32.dll",
        "GetMessageW",
        &[MSG, h, WM_KEYDOWN, WM_KEYUP],
    );
    let waiting = m.cpu.snapshot();
    let steps = m.steps;
    assert_eq!(m.run_slice(4096).unwrap(), State::Yield(Yield::Message));
    m.post_input(WM_MOUSEMOVE, 0, 0x00020003);
    m.post_input(WM_MOUSEMOVE, 0, 0xffff0004);
    assert_eq!(m.run_slice(4096).unwrap(), State::Yield(Yield::Message));
    assert_eq!(m.cpu.snapshot(), waiting);
    assert_eq!(m.steps, steps);
    assert!(m.drain_output().is_empty());
    m.post_input(WM_KEYDOWN, 65, 1);
    assert_eq!(m.run_slice(2).unwrap(), State::CallbackReturned(1));
    assert_eq!(m.cpu.snapshot(), regs);
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 65);
    let out = m.drain_output();
    assert!(matches!(&out[..],[Output::Trace(s)] if s.starts_with("user32.dll!GetMessageW(")));
    assert_eq!(user(&mut m, "TranslateMessage", &[MSG]), 1);
    for remove in [0, 1] {
        assert_eq!(user(&mut m, "PeekMessageW", &[MSG, 0, 0, 0, remove]), 1);
        assert_eq!(m.memory.read_u32(MSG + 4).unwrap(), WM_MOUSEMOVE);
        assert_eq!(m.memory.read_u32(MSG + 20).unwrap(), 4);
        assert_eq!(m.memory.read_u32(MSG + 24).unwrap(), u32::MAX);
    }
    assert_eq!(user(&mut m, "GetMessageW", &[MSG, 0, 0, 0]), 1);
    assert_eq!(m.memory.read_u32(MSG + 4).unwrap(), WM_CHAR);
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 97);
    start(&mut m, "user32.dll", "PeekMessageA", &[MSG, 0, 0, 0, 1]);
    assert_eq!(m.run_slice(10).unwrap(), State::Yield(Yield::Poll));
    assert_eq!(m.run_slice(10).unwrap(), State::CallbackReturned(0));
    user(&mut m, "PostQuitMessage", &[73]);
    assert_eq!(
        user(&mut m, "GetMessageA", &[MSG, h, WM_TIMER, WM_TIMER]),
        0
    );
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 73);
}

#[test]
fn timer_coalesces_and_kill_stops_it() {
    let (mut m, h) = window();
    assert_eq!(user(&mut m, "SetTimer", &[h, 42, 20, 0]), 42);
    m.advance_time(19);
    assert!(m.gui.queue.is_empty());
    m.advance_time(1);
    m.advance_time(100);
    assert_eq!(m.gui.queue.len(), 1);
    assert_eq!(user(&mut m, "GetMessageA", &[MSG, 0, 0, 0]), 1);
    assert_eq!(m.memory.read_u32(MSG + 8).unwrap(), 42);
    assert_eq!(user(&mut m, "DispatchMessageW", &[MSG]), WM_TIMER);
    assert_eq!(user(&mut m, "KillTimer", &[h, 42]), 1);
    m.advance_time(80);
    assert!(!m.has_timers() && m.gui.queue.is_empty());
}

#[test]
fn timer_proc_receives_timer_id_and_returns_to_dispatch() {
    let (mut m, h) = window();
    let proc = m.gui.window(h).unwrap().proc + 32;
    // mov eax,[esp+12] / mov [DATA],eax / ret 16
    m.memory
        .write(proc, &[0x8b, 0x44, 0x24, 12, 0xa3, 0, 0, 0, 0, 0xc2, 16, 0])
        .unwrap();
    m.memory.write_u32(proc + 5, DATA).unwrap();
    user(&mut m, "SetTimer", &[h, 17, 10, proc]);
    m.advance_time(10);
    user(&mut m, "GetMessageA", &[MSG, 0, 0, 0]);
    assert_eq!(user(&mut m, "DispatchMessageA", &[MSG]), 0);
    assert_eq!(m.memory.read_u32(DATA).unwrap(), 17);
    assert_eq!(user(&mut m, "DefWindowProcA", &[h, WM_CLOSE, 0, 0]), 0);
    assert!(!m.has_timers());
    assert!(m.framebuffer().is_none());
}

#[test]
fn sleep_in_wndproc_resumes_the_original_dispatch() {
    let (mut m, h) = window();
    let sleep = m.imports.bind("kernel32.dll", "Sleep").unwrap();
    let proc = m.gui.window(h).unwrap().proc;
    // push 5 / mov eax,Sleep / call eax / mov eax,7 / ret 16
    m.memory
        .write(
            proc,
            &[
                0x6a, 5, 0xb8, 0, 0, 0, 0, 0xff, 0xd0, 0xb8, 7, 0, 0, 0, 0xc2, 16, 0,
            ],
        )
        .unwrap();
    m.memory.write_u32(proc + 3, sleep).unwrap();
    m.post_input(WM_KEYUP, 32, 0);
    user(&mut m, "GetMessageA", &[MSG, 0, 0, 0]);
    let snapshot = m.cpu.snapshot();
    start(&mut m, "user32.dll", "DispatchMessageA", &[MSG]);
    assert_eq!(m.run_slice(100).unwrap(), State::Yield(Yield::Sleep(5)));
    assert_eq!(m.cpu.eip, proc + 9);
    assert_eq!(m.run_slice(100).unwrap(), State::CallbackReturned(7));
    assert_eq!(m.cpu.snapshot(), snapshot);
}

fn pixel(m: &Machine, x: usize, y: usize) -> [u8; 4] {
    let (w, _, data) = m.framebuffer().unwrap();
    let i = 4 * (y * w as usize + x);
    data[i..i + 4].try_into().unwrap()
}

#[test]
fn classic_palette_sysbrush_and_drawedge_match_the_guest_abi() {
    let (mut m, hwnd) = window();
    let dc = user(&mut m, "GetDC", &[hwnd]);
    // Win32 COLORREFs are 00BBGGRR, the backing surface is RGBA.
    for (index, color) in [
        (1, 0xa56e3a),
        (2, 0x6a240a),
        (3, 0x808080),
        (5, 0xffffff),
        (8, 0),
        (9, 0xffffff),
        (12, 0xa56e3a),
        (13, 0x6a240a),
        (14, 0xffffff),
        (15, 0xc8d0d4),
        (16, 0x808080),
        (17, 0x808080),
        (18, 0),
        (20, 0xffffff),
        (21, 0x404040),
        (22, 0xd5dddf),
        (27, 0xf0caa6),
        (28, 0xc0c0c0),
    ] {
        assert_eq!(user(&mut m, "GetSysColor", &[index]), color);
        let brush = user(&mut m, "GetSysColorBrush", &[index]);
        assert_eq!(m.graphics.brush(brush).unwrap(), Some(color));
    }
    crate::gdi::Rect::new(3, 4, 21, 17)
        .write(&mut m.memory, DATA)
        .unwrap();
    assert_eq!(user(&mut m, "DrawEdge", &[dc, DATA, 5, 0x80f]), 1);
    assert_eq!(pixel(&m, 3, 4), [255; 4]);
    assert_eq!(pixel(&m, 4, 5), [223, 221, 213, 255]);
    assert_eq!(pixel(&m, 5, 6), [212, 208, 200, 255]);
    assert_eq!(pixel(&m, 19, 15), [128, 128, 128, 255]);
    assert_eq!(pixel(&m, 20, 16), [64, 64, 64, 255]);
    assert_eq!(pixel(&m, 21, 17), [212, 208, 200, 255]);
    user(&mut m, "DrawEdge", &[dc, DATA, 10, 0x200f]);
    assert_eq!(pixel(&m, 3, 4), [128, 128, 128, 255]);
    assert_eq!(pixel(&m, 4, 5), [64, 64, 64, 255]);
    assert_eq!(pixel(&m, 19, 15), [212, 208, 200, 255]);
    assert_eq!(pixel(&m, 20, 16), [255; 4]);
    let rect = crate::gdi::Rect::read(&m.memory, DATA).unwrap();
    assert_eq!(
        (rect.left, rect.top, rect.right, rect.bottom),
        (5, 6, 19, 15)
    );
}

#[test]
fn modal_over_small_owner_keeps_buttons_visible_and_does_not_leak_keyup() {
    let (mut m, _) = window();
    let before = m.cpu.snapshot();
    start(
        &mut m,
        "user32.dll",
        "MessageBoxA",
        &[0, TITLE, TITLE, 0x24],
    );
    assert_eq!(m.run_slice(128).unwrap(), State::Yield(Yield::Message));
    let (w, h, _) = m.framebuffer().unwrap();
    let rect = m.classic.dialog.as_ref().unwrap().button(1);
    assert!(rect.left >= 0 && rect.top >= 0 && rect.right <= w as i32 && rect.bottom <= h as i32);
    m.post_input(WM_KEYDOWN, 39, 1);
    m.post_input(WM_KEYDOWN, 13, 1);
    assert_eq!(m.run_slice(128).unwrap(), State::CallbackReturned(7));
    assert_eq!(m.cpu.snapshot(), before);
    m.post_input(WM_KEYUP, 13, 0xc0000001);
    assert!(m.gui.queue.is_empty());
    let (w, h, _) = m.framebuffer().unwrap();
    assert_eq!((w, h), (32, 32));
}

#[test]
fn client_edge_and_damage_follow_window_metrics() {
    let (mut m, hwnd) = window();
    // The test WndProc simply returns uMsg, so the same class can be reused.
    user(&mut m, "DestroyWindow", &[hwnd]);
    let style = 0x10cf0000; // WS_VISIBLE | WS_OVERLAPPEDWINDOW
    let hwnd = user(
        &mut m,
        "CreateWindowExA",
        &[0x200, TITLE, TITLE, style, 0, 0, 180, 88, 0, 0, 0, 0],
    );
    let border = user(&mut m, "GetSystemMetrics", &[32]) + user(&mut m, "GetSystemMetrics", &[45]);
    let caption = user(&mut m, "GetSystemMetrics", &[4]);
    let (x, y) = m.client_origin();
    assert_eq!((x, y), (20 + border as i32, 20 + (border + caption) as i32));
    user(&mut m, "GetClientRect", &[hwnd, DATA]);
    let rect = crate::gdi::Rect::read(&m.memory, DATA).unwrap();
    assert_eq!((rect.w(), rect.h()), (168, 57));
    m.take_dirty_rect();
    let dc = user(&mut m, "GetDC", &[hwnd]);
    let brush = user(&mut m, "GetSysColorBrush", &[5]);
    crate::gdi::Rect::new(-100, -100, 3, 5)
        .write(&mut m.memory, DATA)
        .unwrap();
    user(&mut m, "FillRect", &[dc, DATA, brush]);
    assert_eq!(m.take_dirty_rect(), Some([x as u32, y as u32, 3, 5]));
    assert_eq!(pixel(&m, 24, 24), [10, 36, 106, 255]);
    assert_eq!(pixel(&m, 24, 43), [128, 128, 128, 255]);
    assert_eq!(pixel(&m, 25, 44), [64, 64, 64, 255]);
    assert_eq!(pixel(&m, 26, 45), [255; 4]);
}

#[test]
fn controls_exe_separates_nonclient_pixels_and_yields_during_modal_callback() {
    let mut m = Machine::load(
        include_bytes!("../../../../../web/public/controls.exe"),
        crate::Config::default(),
    )
    .unwrap();
    let waiting = State::Yield(Yield::Message);
    assert_eq!(m.run_slice(10000).unwrap(), waiting);
    let w = m.gui.window.as_ref().unwrap();
    let hwnd = w.hwnd;
    assert_eq!((w.bounds.w(), w.bounds.h()), (544, 295));
    assert_eq!(m.client_origin(), (24, 63));
    assert_eq!(user(&mut m, "GetWindowRect", &[hwnd, DATA]), 1);
    let r = crate::gdi::Rect::read(&m.memory, DATA).unwrap();
    assert_eq!((r.left, r.top, r.w(), r.h()), (20, 20, 552, 342));
    let edit = user(&mut m, "GetDlgItem", &[hwnd, 110]);
    assert_ne!(edit, 0);
    user(&mut m, "SetFocus", &[edit]);
    assert_eq!(user(&mut m, "GetFocus", &[]), edit);
    assert!(m.caret_active());
    assert_eq!(pixel(&m, 129, 101), [0, 0, 0, 255]);
    m.advance_time(501);
    assert_eq!(m.run_slice(128).unwrap(), waiting);
    assert_eq!(pixel(&m, 129, 101), [255; 4]);
    user(&mut m, "SendMessageW", &[edit, 0xb1, 0, u32::MAX]);
    assert!(!m.caret_active());
    assert_eq!(pixel(&m, 129, 101), [10, 36, 106, 255]);
    assert!(m.post_input(WM_CHAR, 'X' as u32, 1));
    assert_eq!(user(&mut m, "GetWindowTextW", &[edit, DATA, 32]), 1);
    assert_eq!(m.memory.string(DATA, true).unwrap(), "X");
    assert_eq!(m.run_slice(10000).unwrap(), waiting);
    let pump = m.cpu.snapshot();
    for id in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
        m.post_pointer(id, 0, 90, 305).unwrap();
    }
    assert_eq!(m.run_slice(10000).unwrap(), waiting);
    assert!(m.dialog_open());
    assert_eq!(pixel(&m, 24, 24), [128, 128, 128, 255]);
    let steps = m.steps;
    let modal = m.cpu.snapshot();
    assert_ne!(modal, pump);
    for id in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
        m.post_pointer(id, 0, 500, 306).unwrap(); // Underlying Close is modal-blocked.
    }
    assert_eq!(m.run_slice(10000).unwrap(), waiting);
    assert_eq!(m.steps, steps);
    assert_eq!(m.cpu.snapshot(), modal);
    m.post_input(WM_KEYDOWN, 13, 1);
    assert_eq!(m.run_slice(10000).unwrap(), waiting);
    assert!(!m.dialog_open());
    assert_eq!(pixel(&m, 24, 24), [10, 36, 106, 255]);
    assert_eq!(m.cpu.regs[crate::cpu::ESP], pump[4]);
    m.post_input(WM_CLOSE, 0, 0);
    assert_eq!(m.run_slice(10000).unwrap(), State::Exited(0));
}

#[test]
fn paint_clips_damage_and_selected_objects_have_lifetimes() {
    let (mut m, h) = window();
    for (i, x) in [2, 3, 7, 9].into_iter().enumerate() {
        m.memory.write_u32(DATA + i as u32 * 4, x).unwrap();
    }
    for _ in 0..2 {
        user(&mut m, "InvalidateRect", &[h, DATA, 0]);
    }
    assert_eq!(m.gui.queue.len(), 1);
    let dc = user(&mut m, "BeginPaint", &[h, PS]);
    assert_eq!(
        m.memory.bytes(PS + 8, 16).unwrap(),
        m.memory.bytes(DATA, 16).unwrap()
    );
    let brush = gdi(&mut m, "CreateSolidBrush", &[0x332211]);
    let prev = gdi(&mut m, "SelectObject", &[dc, brush]);
    assert_eq!(gdi(&mut m, "DeleteObject", &[brush]), 0);
    gdi(&mut m, "Rectangle", &[dc, 0, 0, 32, 32]);
    assert_eq!(m.take_dirty_rect(), Some([2, 3, 5, 6]));
    assert_eq!(m.take_dirty_rect(), None);
    assert_eq!(pixel(&m, 2, 3), [0x11, 0x22, 0x33, 255]);
    assert_eq!(pixel(&m, 7, 9), [212, 208, 200, 255]);
    gdi(&mut m, "SelectObject", &[dc, prev]);
    assert_eq!(gdi(&mut m, "DeleteObject", &[brush]), 1);
    user(&mut m, "EndPaint", &[h, PS]);
    let dc = user(&mut m, "GetDC", &[h]);
    let pen = gdi(&mut m, "CreatePen", &[0, 1, 0x0000ff]);
    gdi(&mut m, "SelectObject", &[dc, pen]);
    gdi(&mut m, "MoveToEx", &[dc, 1, 2, DATA]);
    gdi(&mut m, "LineTo", &[dc, 6, 2]);
    assert_eq!(m.take_dirty_rect(), Some([1, 2, 5, 1]));
    assert_eq!(pixel(&m, 5, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&m, 6, 2), [212, 208, 200, 255]);
    assert_eq!(user(&mut m, "ReleaseDC", &[h, dc]), 1);
    assert_eq!(gdi(&mut m, "DeleteObject", &[pen]), 1);
}

#[test]
fn bottom_up_padded_dib_and_shared_section_pixels() {
    let (mut m, h) = window();
    let dc = user(&mut m, "GetDC", &[h]);
    let rgb = DATA + 64;
    for (i, n) in [40, 2, 2, 0x180001, 0].into_iter().enumerate() {
        m.memory.write_u32(DATA + 4 * i as u32, n).unwrap();
    }
    m.memory
        .write(
            rgb,
            &[255, 0, 0, 0, 0, 0, 99, 99, 0, 0, 255, 0, 0, 0, 88, 88],
        )
        .unwrap();
    assert_eq!(
        gdi(
            &mut m,
            "SetDIBitsToDevice",
            &[dc, 0, 0, 2, 2, 0, 0, 0, 2, rgb, DATA, 0]
        ),
        2
    );
    assert_eq!(pixel(&m, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&m, 0, 1), [0, 0, 255, 255]);
    let tmp = gdi(&mut m, "CreateCompatibleDC", &[dc]);
    let bmp = gdi(&mut m, "CreateDIBSection", &[dc, DATA, 0, DATA + 48, 0, 0]);
    let ptr = m.memory.read_u32(DATA + 48).unwrap();
    let old = gdi(&mut m, "SelectObject", &[tmp, bmp]);
    m.memory.write(ptr, &[65, 43, 21]).unwrap();
    gdi(&mut m, "BitBlt", &[dc, 4, 6, 2, 2, tmp, 0, 0, 0xcc0020]);
    assert_eq!(pixel(&m, 4, 7), [21, 43, 65, 255]);
    let rect = DATA + 80;
    m.memory.write_u32(rect + 8, 2).unwrap();
    m.memory.write_u32(rect + 12, 2).unwrap();
    let brush = gdi(&mut m, "CreateSolidBrush", &[0x332211]);
    gdi(&mut m, "FillRect", &[tmp, rect, brush]);
    assert_eq!(m.memory.bytes(ptr, 3).unwrap(), [0x33, 0x22, 0x11]);
    gdi(&mut m, "SelectObject", &[tmp, old]);
    assert_eq!(gdi(&mut m, "DeleteObject", &[bmp]), 1);
    assert_eq!(gdi(&mut m, "DeleteDC", &[tmp]), 1);
}
