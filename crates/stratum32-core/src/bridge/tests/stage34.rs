use super::*;
use crate::cpu::{EBX, EDX};

fn dispatch(m: &mut Machine, addr: u32, args: &[u32]) -> u32 {
    let sp = m.cpu.regs[ESP];
    for &v in args.iter().rev() {
        m.cpu.push(&mut m.memory, v).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x11223344).unwrap();
    m.cpu.eip = addr;
    m.step().unwrap();
    assert_eq!(m.cpu.eip, 0x11223344);
    assert_eq!(m.cpu.regs[ESP], sp);
    m.cpu.regs[EAX]
}

fn factory(m: &mut Machine, dll: &str, name: &str, args: &[u32]) -> u32 {
    let addr = m.imports.bind(dll, name).unwrap();
    dispatch(m, addr, args)
}

fn method(m: &mut Machine, h: u32, slot: u32, args: &[u32]) -> u32 {
    let v = m.memory.read_u32(h).unwrap();
    let addr = m.memory.read_u32(v + slot * 4).unwrap();
    assert!(addr >= THUNK_BASE);
    let mut params = vec![h];
    params.extend(args);
    dispatch(m, addr, &params)
}

fn page(m: &mut Machine) -> u32 {
    call(m, "VirtualAlloc", &[0, 4096, 0x3000, 4])
}

#[test]
fn ddraw7_surfaces_blt_colorkey_flip_palette_and_dc() {
    let mut m = machine();
    let p = page(&mut m);
    assert_eq!(
        factory(&mut m, "ddraw.dll", "DirectDrawCreateEx", &[0, p, 0, 0]),
        0
    );
    let dd = m.memory.read_u32(p).unwrap();
    // SetDisplayMode(32, 16, 32, 60, 0) -> slot 21
    assert_eq!(method(&mut m, dd, 21, &[32, 16, 32, 60, 0]), 0);
    // Primary + backbuffer surface desc
    let desc = p + 64;
    m.memory.bytes_mut(desc, 124).unwrap().fill(0);
    m.memory.write_u32(desc, 124).unwrap();
    m.memory.write_u32(desc + 4, 0x1 | 0x20).unwrap(); // DDSD_CAPS | DDSD_BACKBUFFERCOUNT
    m.memory.write_u32(desc + 20, 1).unwrap();
    m.memory.write_u32(desc + 104, 0x200 | 0x10 | 0x8).unwrap(); // PRIMARY | FLIP | COMPLEX
    assert_eq!(method(&mut m, dd, 6, &[desc, p + 4, 0]), 0); // CreateSurface
    let primary = m.memory.read_u32(p + 4).unwrap();
    // GetAttachedSurface -> slot 12
    m.memory.write_u32(p + 12, 0x4).unwrap(); // DDSCAPS_BACKBUFFER
    assert_eq!(method(&mut m, primary, 12, &[p + 12, p + 8]), 0);
    let back = m.memory.read_u32(p + 8).unwrap();
    assert_ne!(back, primary);

    // ColorFill backbuffer red (0x00ff0000) via Blt (slot 5)
    let bltfx = p + 256;
    m.memory.bytes_mut(bltfx, 100).unwrap().fill(0);
    m.memory.write_u32(bltfx, 100).unwrap();
    m.memory.write_u32(bltfx + 80, 0x00ff_0000).unwrap();
    assert_eq!(method(&mut m, back, 5, &[0, 0, 0, 0x400, bltfx]), 0);

    // Offscreen 4x4 sprite with color key 0x0000ff00 at (0,0) and blue elsewhere
    let sdesc = p + 400;
    m.memory.bytes_mut(sdesc, 124).unwrap().fill(0);
    m.memory.write_u32(sdesc, 124).unwrap();
    m.memory.write_u32(sdesc + 4, 0x1 | 0x2 | 0x4).unwrap();
    m.memory.write_u32(sdesc + 8, 4).unwrap();
    m.memory.write_u32(sdesc + 12, 4).unwrap();
    assert_eq!(method(&mut m, dd, 6, &[sdesc, p + 16, 0]), 0);
    let spr = m.memory.read_u32(p + 16).unwrap();
    assert_eq!(method(&mut m, spr, 25, &[0, sdesc, 1, 0]), 0); // Lock
    let sptr = m.memory.read_u32(sdesc + 36).unwrap();
    m.memory.write_u32(sptr, 0x0000_ff00).unwrap(); // transparent key
    m.memory.write_u32(sptr + 4, 0x0000_00ff).unwrap(); // blue
    assert_eq!(method(&mut m, spr, 32, &[0]), 0); // Unlock
    m.memory.write_u32(p + 20, 0x0000_ff00).unwrap();
    m.memory.write_u32(p + 24, 0x0000_ff00).unwrap();
    assert_eq!(method(&mut m, spr, 29, &[8, p + 20]), 0); // SetColorKey
                                                          // BltFast (slot 7) with DDBLTFAST_SRCCOLORKEY (1)
    assert_eq!(method(&mut m, back, 7, &[0, 0, spr, 0, 1]), 0);

    // Flip (slot 11) and verify front RGBA pixels
    assert_eq!(method(&mut m, primary, 11, &[0, 0]), 0);
    let (_, _, rgba) = m.graphics.framebuffer().unwrap();
    assert_eq!(&rgba[0..4], &[255, 0, 0, 255]); // key skipped -> red background
    assert_eq!(&rgba[4..8], &[0, 0, 255, 255]); // copied blue pixel

    // GetDC (17) / ReleaseDC (26)
    assert_eq!(method(&mut m, primary, 17, &[p + 28]), 0);
    let dc = m.memory.read_u32(p + 28).unwrap();
    assert_ne!(dc, 0);
    assert_eq!(method(&mut m, primary, 26, &[dc]), 0);

    // CreatePalette (5) / CreateClipper (4)
    assert_eq!(method(&mut m, dd, 5, &[0, 0, p + 32, 0]), 0);
    let pal = m.memory.read_u32(p + 32).unwrap();
    assert_eq!(method(&mut m, primary, 31, &[pal]), 0);
    assert_eq!(method(&mut m, dd, 4, &[0, p + 36, 0]), 0);
    let clip = m.memory.read_u32(p + 36).unwrap();
    assert_eq!(method(&mut m, clip, 8, &[0, 0x10001]), 0); // SetHWnd
    assert_eq!(method(&mut m, clip, 4, &[p + 40]), 0); // GetHWnd
    assert_eq!(m.memory.read_u32(p + 40).unwrap(), 0x10001);
}

#[test]
fn d3d8_dxt_multitexture_and_render_target() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d8.dll", "Direct3DCreate8", &[220]);
    assert_eq!(method(&mut m, d, 15, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();

    // DXT1 4x4 punchthrough (c0=0 <= c1=0xf800 red, bits=0x0000_000c -> texel 0=black, texel 1=transparent)
    assert_eq!(
        method(&mut m, dev, 20, &[4, 4, 1, 0, 0x3154_5844, 1, p + 68]),
        0
    );
    let t1 = m.memory.read_u32(p + 68).unwrap();
    assert_eq!(method(&mut m, t1, 16, &[0, p + 72, 0, 0]), 0);
    let ptr = m.memory.read_u32(p + 76).unwrap();
    m.memory.write_u16(ptr, 0x0000).unwrap();
    m.memory.write_u16(ptr + 2, 0xf800).unwrap();
    m.memory.write_u32(ptr + 4, 0x0000_000c).unwrap(); // texel 0=0, texel 1=3 (transparent)
    assert_eq!(method(&mut m, t1, 17, &[0]), 0);

    // DXT5 4x4 texture (alpha a0=200, a1=0, idx 0 -> 200)
    assert_eq!(
        method(&mut m, dev, 20, &[4, 4, 1, 0, 0x3554_5844, 1, p + 80]),
        0
    );
    let t5 = m.memory.read_u32(p + 80).unwrap();
    assert_eq!(method(&mut m, t5, 16, &[0, p + 84, 0, 0]), 0);
    let p5 = m.memory.read_u32(p + 88).unwrap();
    m.memory.write_u8(p5, 200).unwrap();
    m.memory.write_u8(p5 + 1, 0).unwrap();
    m.memory.write_u16(p5 + 8, 0x001f).unwrap(); // pure blue
    m.memory.write_u16(p5 + 10, 0x0000).unwrap();
    assert_eq!(method(&mut m, t5, 17, &[0]), 0);

    // CreateRenderTarget (25) + SetRenderTarget (31) + GetRenderTarget (32)
    assert_eq!(method(&mut m, dev, 25, &[64, 64, 21, 0, 0, p + 92]), 0);
    let rt = m.memory.read_u32(p + 92).unwrap();
    assert_eq!(method(&mut m, dev, 31, &[rt, 0]), 0);
    assert_eq!(method(&mut m, dev, 32, &[p + 96]), 0);
    assert_eq!(m.memory.read_u32(p + 96).unwrap(), rt);
    assert_eq!(method(&mut m, rt, 2, &[]), 1);

    // Multi-texture stage 0 = t1, stage 1 = t5, D3DFVF_XYZRHW | D3DFVF_TEX2 (0x204), stride 32
    assert_eq!(method(&mut m, dev, 61, &[0, t1]), 0);
    assert_eq!(method(&mut m, dev, 61, &[1, t5]), 0);
    assert_eq!(method(&mut m, dev, 63, &[1, 1, 4]), 0); // stage1 colorOp = MODULATE
    assert_eq!(method(&mut m, dev, 76, &[0x204]), 0);
    let vbuf = p + 200;
    m.memory.bytes_mut(vbuf, 32 * 3).unwrap().fill(0);
    m.memory.write_u32(vbuf + 24, 0.25f32.to_bits()).unwrap();
    m.memory.write_u32(vbuf + 28, 0.75f32.to_bits()).unwrap();
    assert_eq!(method(&mut m, dev, 72, &[4, 1, vbuf, 32]), 0);

    let cmds = m.take_gpu();
    assert_eq!(&cmds[..3], &[1, 640, 480]);
    assert_eq!(&cmds[3..7], &[8, rt, 64, 64]);
    assert_eq!(&cmds[7..11], &[4, t1, 4, 4]);
    assert_eq!(cmds[11], u32::from_le_bytes([0, 0, 0, 255]));
    assert_eq!(cmds[12], u32::from_le_bytes([0, 0, 0, 0])); // punchthrough
    let t5_at = 11 + 16;
    assert_eq!(&cmds[t5_at..t5_at + 4], &[4, t5, 4, 4]);
    assert_eq!(cmds[t5_at + 4], u32::from_le_bytes([0, 0, 255, 200]));
    let draw_at = t5_at + 4 + 16;
    let draw = &cmds[draw_at..];
    assert_eq!(&draw[..4], &[7, 4, 3, t1]);
    assert_eq!(draw[34], t5);
    assert_eq!(draw[35], 4); // stage 1 colorOp
    assert_eq!(
        &draw[41 + 7..41 + 9],
        &[0.25f32.to_bits(), 0.75f32.to_bits()]
    );
}

#[test]
fn winmm_midi_and_joystick_graceful_absence() {
    let mut m = machine();
    let p = page(&mut m);
    let mm = |m: &mut Machine, name: &str, args: &[u32]| {
        let addr = m.imports.bind("winmm.dll", name).unwrap();
        dispatch(m, addr, args)
    };
    assert_eq!(mm(&mut m, "joyGetNumDevs", &[]), 0);
    assert_eq!(mm(&mut m, "joyGetPos", &[0, p]), 165);
    assert_eq!(mm(&mut m, "midiOutGetNumDevs", &[]), 0);
    assert_eq!(mm(&mut m, "waveOutGetNumDevs", &[]), 0);
    assert_eq!(mm(&mut m, "midiOutOpen", &[p, 0, 0, 0, 0]), 6);
    assert_eq!(mm(&mut m, "midiOutShortMsg", &[0, 0x00403c90]), 5);
    assert_eq!(mm(&mut m, "midiOutReset", &[0]), 5);
    assert_eq!(mm(&mut m, "midiOutClose", &[0]), 5);
    assert_eq!(mm(&mut m, "midiOutGetVolume", &[0, p]), 6);
}

#[test]
fn hardware_divide_by_zero_and_av_dispatch_to_seh() {
    let mut m = machine();
    let code = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    let resume_ip = code + 0x40;
    // Handler: store ExceptionCode ([esp+4]->[0]) to [code+0x80], set ctx.Eax=99, ctx.Eip=resume_ip, return 0.
    let mut handler = vec![
        0x8b, 0x44, 0x24, 0x04, // mov eax, [esp+4] (EXCEPTION_RECORD*)
        0x8b, 0x00, // mov eax, [eax]
        0xa3, // mov [code+0x80], eax
    ];
    handler.extend((code + 0x80).to_le_bytes());
    handler.extend([0x8b, 0x4c, 0x24, 0x0c]); // mov ecx, [esp+12] (CONTEXT*)
    handler.extend([0xc7, 0x81, 176, 0, 0, 0, 99, 0, 0, 0]); // ctx.Eax = 99
    handler.extend([0xc7, 0x81, 184, 0, 0, 0]);
    handler.extend(resume_ip.to_le_bytes()); // ctx.Eip = resume_ip
    handler.extend([0x31, 0xc0, 0xc3]); // xor eax, eax; ret
    m.memory.write(code, &handler).unwrap();

    // Fault 1: idiv ebx (ebx=0) at code+0x30
    m.memory.write(code + 0x30, &[0xf7, 0xfb]).unwrap();
    // Fault 2: mov eax, [0] at code+0x38
    m.memory.write(code + 0x38, &[0xa1, 0, 0, 0, 0]).unwrap();
    // Resume landing pad: self-loop (jmp $) so run_slice stops cleanly at resume_ip.
    m.memory.write(resume_ip, &[0xeb, 0xfe]).unwrap();

    let sp = m.cpu.regs[ESP] - 16;
    m.cpu.regs[ESP] = sp;
    m.memory.write_u32(crate::runtime::TEB, sp).unwrap();
    m.memory.write_u32(sp, u32::MAX).unwrap();
    m.memory.write_u32(sp + 4, code).unwrap();

    // Trigger #DE
    m.cpu.regs[EAX] = 10;
    m.cpu.regs[EDX] = 0;
    m.cpu.regs[EBX] = 0;
    m.cpu.eip = code + 0x30;
    m.run_slice(64).unwrap();
    assert_eq!(m.memory.read_u32(code + 0x80).unwrap(), 0xc000_0094);
    assert_eq!(m.cpu.regs[EAX], 99);
    assert!(m.cpu.eip >= resume_ip);

    // Trigger AV
    m.cpu.eip = code + 0x38;
    m.memory.write_u32(code + 0x80, 0).unwrap();
    m.cpu.regs[EAX] = 0;
    m.run_slice(64).unwrap();
    assert_eq!(m.memory.read_u32(code + 0x80).unwrap(), 0xc000_0005);
    assert_eq!(m.cpu.regs[EAX], 99);
}

#[test]
fn sse_sse2_cpuid_and_static_import_scanner() {
    let mut m = machine();
    let code = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    let data = page(&mut m);
    // CPUID leaf 1 -> EDX has SSE (1<<25) and SSE2 (1<<26)
    m.memory.write(code, &[0x0f, 0xa2]).unwrap();
    m.cpu.regs[EAX] = 1;
    m.cpu.eip = code;
    m.step().unwrap();
    assert_ne!(m.cpu.regs[EDX] & (1 << 25), 0);
    assert_ne!(m.cpu.regs[EDX] & (1 << 26), 0);

    // cvtsi2ss xmm0, eax (10); addss xmm0, xmm0 (20); cvttss2si ebx, xmm0; ucomiss xmm0, xmm0; stmxcsr [data]
    let seq: &[u8] = &[
        0xf3, 0x0f, 0x2a, 0xc0, // cvtsi2ss xmm0, eax
        0xf3, 0x0f, 0x58, 0xc0, // addss xmm0, xmm0
        0xf3, 0x0f, 0x2c, 0xd8, // cvttss2si ebx, xmm0
        0x0f, 0x2e, 0xc0, // ucomiss xmm0, xmm0
        0x0f, 0xae, 0x1d, // stmxcsr [data]
    ];
    let mut buf = seq.to_vec();
    buf.extend(data.to_le_bytes());
    m.memory.write(code + 16, &buf).unwrap();
    m.cpu.regs[EAX] = 10;
    m.cpu.eip = code + 16;
    m.run_slice(5).unwrap();
    assert_eq!(m.cpu.regs[EBX], 20);
    assert_ne!(m.cpu.eflags & 0x40, 0); // ZF set for equal
    assert_eq!(m.memory.read_u32(data).unwrap(), 0x1f80);

    // Static import scan on built-in hello.exe & controls.exe -> 100% supported
    for pe in [
        &include_bytes!("../../../../../web/public/hello.exe")[..],
        &include_bytes!("../../../../../web/public/controls.exe")[..],
    ] {
        let imports = crate::inspect_imports(pe).unwrap();
        assert!(!imports.is_empty());
        for (dll, syms) in imports {
            for sym in syms {
                assert!(
                    crate::api_supported(&dll, &sym),
                    "missing import {dll}!{sym}"
                );
            }
        }
    }
}

#[test]
fn winmm_virtual_midi_device_caps_messages_headers_and_lifetime() {
    let mut m = machine();
    m.enable_midi();
    let p = page(&mut m);
    let mm = |m: &mut Machine, name: &str, a: &[u32]| factory(m, "winmm.dll", name, a);
    assert_eq!(mm(&mut m, "midiOutGetNumDevs", &[]), 1);
    m.memory.write_u32(p + 84, 0xdeadbeef).unwrap();
    assert_eq!(mm(&mut m, "midiOutGetDevCapsW", &[0, p, 84]), 0);
    assert_eq!(m.memory.string(p + 8, true).unwrap(), "Stratum32 MIDI");
    assert_eq!(m.memory.read_u16(p + 72).unwrap(), 7);
    assert_eq!(m.memory.read_u32(p + 84).unwrap(), 0xdeadbeef);
    assert_eq!(mm(&mut m, "midiOutOpen", &[p, 1, 0, 0, 0]), 2);
    assert_eq!(mm(&mut m, "midiOutOpen", &[p, u32::MAX, 0, 0, 0]), 0);
    let h = m.memory.read_u32(p).unwrap();
    assert_eq!(mm(&mut m, "midiOutOpen", &[p + 4, 0, 0, 0, 0]), 4);
    assert_eq!(mm(&mut m, "midiOutSetVolume", &[h, 0x12345678]), 0);
    assert_eq!(mm(&mut m, "midiOutGetVolume", &[h, p + 4]), 0);
    assert_eq!(m.memory.read_u32(p + 4).unwrap(), 0x12345678);
    assert_eq!(mm(&mut m, "midiOutShortMsg", &[h, 0x00403c90]), 0);
    assert_eq!(mm(&mut m, "midiOutShortMsg", &[h, 0x00003c80]), 0);
    assert_eq!(
        m.take_midi(),
        [
            0,
            0,
            2,
            u32::MAX,
            2,
            0x12345678,
            1,
            0x00403c90,
            1,
            0x00003c80
        ]
    );
    let header = p + 128;
    m.memory.write_u32(header, p + 256).unwrap();
    m.memory.write_u32(header + 4, 6).unwrap();
    m.memory
        .write(p + 256, &[0xf0, 0x7e, 0x7f, 9, 1, 0xf7])
        .unwrap();
    assert_eq!(mm(&mut m, "midiOutLongMsg", &[h, header, 64]), 64);
    assert_eq!(mm(&mut m, "midiOutPrepareHeader", &[h, header, 64]), 0);
    assert_eq!(mm(&mut m, "midiOutLongMsg", &[h, header, 64]), 0);
    assert_eq!(m.memory.read_u32(header + 16).unwrap(), 3);
    assert_eq!(mm(&mut m, "midiOutUnprepareHeader", &[h, header, 64]), 0);
    assert_eq!(m.memory.read_u32(header + 16).unwrap(), 1);
    assert_eq!(mm(&mut m, "midiOutClose", &[h]), 0);
    assert_eq!(mm(&mut m, "midiOutReset", &[h]), 5);
    assert_eq!(m.take_midi(), [0, 0]);
}

#[test]
fn midi_open_and_close_callback_use_five_guest_arguments() {
    let mut m = machine();
    m.enable_midi();
    let p = page(&mut m);
    let cb = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // mov eax,[esp+8] / mov [p+8],eax / ret 20
    let mut code = vec![0x8b, 0x44, 0x24, 8, 0xa3];
    code.extend((p + 8).to_le_bytes());
    code.extend([0xc2, 20, 0]);
    m.memory.write(cb, &code).unwrap();
    for msg in [0x3c7, 0x3c8] {
        let (name, args) = if msg == 0x3c7 {
            ("midiOutOpen", vec![p, 0, cb, 42, 0x30000])
        } else {
            ("midiOutClose", vec![m.memory.read_u32(p).unwrap()])
        };
        let sp = m.cpu.regs[ESP];
        for arg in args.iter().rev() {
            m.cpu.push(&mut m.memory, *arg).unwrap();
        }
        m.cpu.push(&mut m.memory, 0x123456).unwrap();
        m.cpu.eip = m.imports.bind("winmm.dll", name).unwrap();
        for _ in 0..8 {
            m.step().unwrap();
            if m.cpu.eip == 0x123456 {
                break;
            }
        }
        assert_eq!(
            (m.cpu.eip, m.cpu.regs[ESP], m.cpu.regs[EAX]),
            (0x123456, sp, 0)
        );
        assert_eq!(m.memory.read_u32(p + 8).unwrap(), msg);
    }
}
