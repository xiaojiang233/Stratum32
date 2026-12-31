use super::*;

// Use guest addresses for every indirect call, including the IUnknown prefix.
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
fn acquire_copy_state_and_unacquire() {
    let mut m = machine();
    let p = page(&mut m);
    m.memory
        .write(p, &0x308079bf3a48a24daa995d64ed369700u128.to_be_bytes())
        .unwrap();
    assert_eq!(
        factory(
            &mut m,
            "dinput8.dll",
            "DirectInput8Create",
            &[0, 0x800, p, p + 16, 0]
        ),
        0
    );
    let input = m.memory.read_u32(p + 16).unwrap();
    m.memory
        .write(p, &0x612b1d6fa0d5cf11bfc7444553540000u128.to_be_bytes())
        .unwrap();
    assert_eq!(method(&mut m, input, 3, &[p, p + 20, 0]), 0);
    let kb = m.memory.read_u32(p + 20).unwrap();
    m.memory.write_u32(p + 12, 256).unwrap();
    assert_eq!(method(&mut m, kb, 11, &[p]), 0);
    assert_eq!(method(&mut m, kb, 13, &[1, 6]), 0);
    assert_eq!(method(&mut m, kb, 7, &[]), 0);
    for down in [true, false] {
        m.set_key(90, 44, down);
        assert_eq!(method(&mut m, kb, 9, &[256, p + 32]), 0);
        assert_eq!(
            m.memory.read_u8(p + 32 + 44).unwrap(),
            if down { 128 } else { 0 }
        );
    }
    assert_eq!(method(&mut m, kb, 8, &[]), 0);
    assert_ne!(method(&mut m, kb, 9, &[256, p + 32]), 0);
    assert_eq!(method(&mut m, kb, 2, &[]), 0);
}

#[test]
fn directsound_lock_and_play_pcm() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    assert_eq!(factory(&mut m, "dsound.dll", "#11", &[0, p, 0]), 0);
    let ds = m.memory.read_u32(p).unwrap();
    for (i, v) in [20, 0, 16, 0, p + 40].iter().enumerate() {
        m.memory.write_u32(p + 8 + i as u32 * 4, *v).unwrap();
    }
    for (i, v) in [0x10001, 8000, 8000, 0x80001].iter().enumerate() {
        m.memory.write_u32(p + 40 + i as u32 * 4, *v).unwrap();
    }
    assert_eq!(method(&mut m, ds, 3, &[p + 8, p + 4, 0]), 0);
    let b = m.memory.read_u32(p + 4).unwrap();
    assert_eq!(method(&mut m, b, 11, &[0, 16, p + 64, p + 68, 0, 0, 0]), 0);
    let data = m.memory.read_u32(p + 64).unwrap();
    m.memory.write(data, &[128; 16]).unwrap();
    assert_eq!(method(&mut m, b, 19, &[data, 16, 0, 0]), 0);
    assert_eq!(method(&mut m, b, 12, &[0, 0, 0]), 0);
    let events = m.take_audio();
    assert_eq!(events[..5], [1, b, 8000, 1, 8]);
    assert_eq!(&events[10..], &[0x80808080; 4]);
}

#[test]
fn create_device_via_vtable_and_present() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d8.dll", "Direct3DCreate8", &[220]);
    assert_eq!(method(&mut m, d, 4, &[]), 1);
    assert_eq!(method(&mut m, d, 1, &[]), 2);
    assert_eq!(method(&mut m, d, 2, &[]), 1);
    assert_eq!(method(&mut m, d, 15, &[0, 1, 0, 32, p, p + 64]), 0);
    let device = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, device, 15, &[0, 0, 0, 0]), 0);
    assert_eq!(m.frame_count(), 1);
    assert_eq!(m.take_gpu(), [1, 640, 480, 3]);
}

#[test]
fn surface_lock_dma_texture_transform_and_quad_batch() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d8.dll", "Direct3DCreate8", &[220]);
    assert_eq!(method(&mut m, d, 15, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, dev, 20, &[2, 2, 1, 0, 21, 1, p + 68]), 0);
    let tex = m.memory.read_u32(p + 68).unwrap();
    assert_eq!(method(&mut m, tex, 15, &[0, p + 72]), 0);
    let surf = m.memory.read_u32(p + 72).unwrap();
    assert_eq!(method(&mut m, surf, 9, &[p + 76, 0, 0]), 0);
    assert_eq!(m.memory.read_u32(p + 76).unwrap(), 8);
    let base = m.memory.read_u32(p + 80).unwrap();
    m.memory.write_u32(base, 0x88112233).unwrap();
    assert_eq!(method(&mut m, surf, 10, &[]), 0);
    assert_eq!(method(&mut m, surf, 2, &[]), 0);
    assert_eq!(method(&mut m, dev, 61, &[0, tex]), 0);
    assert_eq!(method(&mut m, dev, 76, &[0x102]), 0);
    for (offset, value) in [(0, 0.5f32), (5, 0.5), (8, 0.25), (9, 0.125)] {
        m.memory
            .write_u32(p + 100 + 4 * offset, value.to_bits())
            .unwrap();
    }
    assert_eq!(method(&mut m, dev, 37, &[16, p + 100]), 0);
    assert_eq!(method(&mut m, dev, 63, &[0, 24, 2]), 0);
    m.memory.write_u32(p + 212, 1.0f32.to_bits()).unwrap();
    for _ in 0..2 {
        assert_eq!(method(&mut m, dev, 72, &[5, 2, p + 200, 20]), 0);
    }
    let data = m.take_gpu();
    assert_eq!(data[..8], [1, 640, 480, 4, tex, 2, 2, 0x88332211]);
    let cmd = &data[11..];
    assert_eq!(cmd[..4], [7, 4, 12, tex]);
    assert_eq!(cmd.len(), 41 + 9 * 12);
    assert_eq!(&cmd[46..48], &[0.75f32.to_bits(), 0.125f32.to_bits()]);
}

#[test]
fn viewport_depth_range_in_draw_command() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d8.dll", "Direct3DCreate8", &[220]);
    assert_eq!(method(&mut m, d, 15, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, dev, 76, &[0x102]), 0);
    let write_vp = |m: &mut Machine, min_z: f32, max_z: f32| {
        for (i, v) in [32u32, 16, 384, 448, min_z.to_bits(), max_z.to_bits()]
            .iter()
            .enumerate()
        {
            m.memory.write_u32(p + 100 + i as u32 * 4, *v).unwrap();
        }
        assert_eq!(method(m, dev, 40, &[p + 100]), 0);
    };
    write_vp(&mut m, 0.5, 1.0);
    assert_eq!(method(&mut m, dev, 72, &[5, 2, p + 200, 20]), 0);
    write_vp(&mut m, 0.0, 0.5);
    assert_eq!(method(&mut m, dev, 72, &[5, 2, p + 200, 20]), 0);
    let data = m.take_gpu();
    assert_eq!(&data[..3], &[1, 640, 480]);
    let c1 = &data[3..];
    assert_eq!(&c1[..4], &[7, 4, 6, 0]);
    assert_eq!(
        &c1[4..10],
        &[32, 16, 384, 448, 0.5f32.to_bits(), 1.0f32.to_bits()]
    );
    let c2 = &c1[41 + 6 * 9..];
    assert_eq!(&c2[..4], &[7, 4, 6, 0]);
    assert_eq!(
        &c2[4..10],
        &[32, 16, 384, 448, 0.0f32.to_bits(), 0.5f32.to_bits()]
    );
}

#[test]
fn mmio_riff_wave_streaming_and_seek() {
    let mut m = machine();
    let p = page(&mut m);
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&44u32.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&[1, 0, 2, 0]);
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&176400u32.to_le_bytes());
    wav.extend_from_slice(&[4, 0, 16, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&8u32.to_le_bytes());
    wav.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    m.vfs.cwd = "C:/game".into();
    m.vfs.mount("C:/game/bgm/test.wav", wav);
    m.memory.write(p, b"bgm/test.wav\0").unwrap();
    let mm = |m: &mut Machine, name: &str, args: &[u32]| {
        let addr = m.imports.bind("winmm.dll", name).unwrap();
        dispatch(m, addr, args)
    };
    let h = mm(&mut m, "mmioOpenA", &[p, p + 64, 0x10000]);
    assert_ne!(h, 0);
    let ck_parent = p + 160;
    assert_eq!(mm(&mut m, "mmioDescend", &[h, ck_parent, 0, 0]), 0);
    assert_eq!(m.memory.bytes(ck_parent, 4).unwrap(), b"RIFF");
    assert_eq!(m.memory.bytes(ck_parent + 8, 4).unwrap(), b"WAVE");
    let ck_sub = p + 192;
    m.memory.write(ck_sub, b"fmt ").unwrap();
    assert_eq!(mm(&mut m, "mmioDescend", &[h, ck_sub, ck_parent, 0x10]), 0);
    assert_eq!(mm(&mut m, "mmioRead", &[h, p + 224, 16]), 16);
    assert_eq!(m.memory.read_u16(p + 224).unwrap(), 1);
    assert_eq!(m.memory.read_u32(p + 228).unwrap(), 44100);
    assert_eq!(mm(&mut m, "mmioAscend", &[h, ck_sub, 0]), 0);
    m.memory.write(ck_sub, b"data").unwrap();
    assert_eq!(mm(&mut m, "mmioDescend", &[h, ck_sub, ck_parent, 0x10]), 0);
    assert_eq!(m.memory.read_u32(ck_sub + 4).unwrap(), 8);
    assert_eq!(m.memory.read_u32(ck_sub + 12).unwrap(), 44);
    assert_eq!(mm(&mut m, "mmioGetInfo", &[h, p + 64, 0]), 0);
    assert_eq!(mm(&mut m, "mmioAdvance", &[h, p + 64, 0]), 0);
    let next = m.memory.read_u32(p + 64 + 0x1c).unwrap();
    let end = m.memory.read_u32(p + 64 + 0x20).unwrap();
    assert_eq!(end - next, 8);
    assert_eq!(m.memory.bytes(next, 8).unwrap(), &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(mm(&mut m, "mmioSeek", &[h, 44, 0]), 44);
    assert_eq!(mm(&mut m, "mmioClose", &[h, 0]), 0);
    assert_eq!(mm(&mut m, "mmioClose", &[h, 0]), 5);
}

#[test]
fn cooperative_thread_msgwait_and_directsound_notify_stream() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let ds_out = p;
    assert_eq!(factory(&mut m, "dsound.dll", "#11", &[0, ds_out, 0]), 0);
    let ds = m.memory.read_u32(ds_out).unwrap();
    // 1000 Hz, mono, 8-bit, buffer 100 bytes (100 ms full lap)
    for (i, v) in [20, 0x100, 100, 0, p + 40].iter().enumerate() {
        m.memory.write_u32(p + 8 + i as u32 * 4, *v).unwrap();
    }
    for (i, v) in [0x10001, 1000, 1000, 0x80001].iter().enumerate() {
        m.memory.write_u32(p + 40 + i as u32 * 4, *v).unwrap();
    }
    assert_eq!(method(&mut m, ds, 3, &[p + 8, p + 4, 0]), 0);
    let buf = m.memory.read_u32(p + 4).unwrap();
    m.memory
        .write(
            p + 80,
            &0x830721b0cd89d011af0800a0c925cd16u128.to_be_bytes(),
        )
        .unwrap();
    assert_eq!(method(&mut m, buf, 0, &[p + 80, p + 96]), 0);
    let notify = m.memory.read_u32(p + 96).unwrap();
    let ev = call(&mut m, "CreateEventA", &[0, 0, 0, 0]);
    m.memory.write_u32(p + 100, 50).unwrap();
    m.memory.write_u32(p + 104, ev).unwrap();
    assert_eq!(method(&mut m, notify, 3, &[1, p + 100]), 0);
    assert_eq!(method(&mut m, notify, 2, &[]), 0);
    // Lock/fill/play
    assert_eq!(
        method(&mut m, buf, 11, &[0, 100, p + 120, p + 124, 0, 0, 0]),
        0
    );
    let ptr = m.memory.read_u32(p + 120).unwrap();
    m.memory.write(ptr, &[128; 100]).unwrap();
    assert_eq!(method(&mut m, buf, 19, &[ptr, 100, 0, 0]), 0);
    assert_eq!(method(&mut m, buf, 12, &[0, 0, 1]), 0);
    let play_ev = m.take_audio();
    assert_eq!(play_ev[0], 1);
    assert_eq!(play_ev[7], 3); // looped | streaming
                               // Unlock while playing emits op=2 patch
    assert_eq!(
        method(&mut m, buf, 11, &[0, 8, p + 120, p + 124, 0, 0, 0]),
        0
    );
    m.memory.write(ptr, &[200; 8]).unwrap();
    assert_eq!(method(&mut m, buf, 19, &[ptr, 8, 0, 0]), 0);
    let patch_ev = m.take_audio();
    assert_eq!(&patch_ev[..4], &[2, buf, 0, 8]);
    assert_eq!(&patch_ev[4..], &[0xc8c8c8c8, 0xc8c8c8c8]);
    // Spawn worker thread: calls MsgWaitForMultipleObjects(1, [ev], 0, INFINITE, 0xbf),
    // writes result to [p+200], then exits via ret 4.
    let code = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    let msg_wait = m
        .imports
        .bind("user32.dll", "MsgWaitForMultipleObjects")
        .unwrap();
    m.memory.write_u32(p + 160, ev).unwrap();
    let mut seq = Vec::new();
    seq.extend([0x68, 0xbf, 0x00, 0x00, 0x00]); // push 0xbf
    seq.extend([0x6a, 0xff]); // push -1
    seq.extend([0x6a, 0x00]); // push 0
    seq.push(0x68);
    seq.extend((p + 160).to_le_bytes()); // push &ev
    seq.extend([0x6a, 0x01]); // push 1
    seq.push(0xb8);
    seq.extend(msg_wait.to_le_bytes());
    seq.extend([0xff, 0xd0]); // call eax
    seq.push(0xa3);
    seq.extend((p + 200).to_le_bytes()); // mov [p+200], eax
    seq.extend([0x31, 0xc0, 0xc2, 0x04, 0x00]); // xor eax,eax; ret 4
    m.memory.write(code, &seq).unwrap();
    let th = call(&mut m, "CreateThread", &[0, 0, code, 0, 0, p + 164]);
    assert_ne!(th, 0);
    // Advance audio past 50ms notify offset to wake the worker thread.
    m.advance_audio(60);
    // WaitForSingleObject on worker thread completes with WAIT_OBJECT_0.
    let wfso = m
        .imports
        .bind("kernel32.dll", "WaitForSingleObject")
        .unwrap();
    m.cpu.push(&mut m.memory, u32::MAX).unwrap();
    m.cpu.push(&mut m.memory, th).unwrap();
    m.cpu.push(&mut m.memory, 0x1234).unwrap();
    m.cpu.eip = wfso;
    for _ in 0..20 {
        m.step().unwrap();
        if m.cpu.eip == 0x1234 {
            break;
        }
    }
    assert_eq!(m.cpu.eip, 0x1234);
    assert_eq!(m.cpu.regs[EAX], 0);
    assert_eq!(m.memory.read_u32(p + 200).unwrap(), 0);
    assert_eq!(call(&mut m, "CloseHandle", &[th]), 1);
    assert_eq!(call(&mut m, "CloseHandle", &[ev]), 1);
    m.advance_audio(10);
    assert_eq!(method(&mut m, buf, 18, &[]), 0);
}

#[test]
fn ddraw_v1_and_dsound_caps_and_format() {
    let mut m = machine();
    let p = page(&mut m);
    // DirectDrawCreate returns IDirectDraw (v1) with 4-arg SetDisplayMode and 108-byte DDSURFACEDESC.
    assert_eq!(
        factory(&mut m, "ddraw.dll", "DirectDrawCreate", &[0, p, 0]),
        0
    );
    let dd = m.memory.read_u32(p).unwrap();
    assert_eq!(method(&mut m, dd, 20, &[0, 0x11]), 0);
    assert_eq!(method(&mut m, dd, 21, &[320, 200, 16]), 0);
    let desc = p + 64;
    m.memory.bytes_mut(desc, 124).unwrap().fill(0);
    m.memory.write_u32(desc, 108).unwrap();
    m.memory.write_u32(desc + 4, 1).unwrap(); // DDSD_CAPS
    m.memory.write_u32(desc + 104, 0x200).unwrap(); // DDSCAPS_PRIMARYSURFACE
    m.memory.write_u32(desc + 108, 0xdead_beef).unwrap();
    m.memory.write_u32(desc + 120, 0xcafe_babe).unwrap();
    assert_eq!(method(&mut m, dd, 6, &[desc, p + 4, 0]), 0);
    let surf = m.memory.read_u32(p + 4).unwrap();
    assert_eq!(method(&mut m, surf, 22, &[desc]), 0);
    assert_eq!(m.memory.read_u32(desc).unwrap(), 108);
    assert_eq!(m.memory.read_u32(desc + 12).unwrap(), 320);
    assert_eq!(m.memory.read_u32(desc + 8).unwrap(), 200);
    assert_eq!(m.memory.read_u32(desc + 108).unwrap(), 0xdead_beef);
    assert_eq!(m.memory.read_u32(desc + 120).unwrap(), 0xcafe_babe);

    // IDirectSound8::GetCaps / GetSpeakerConfig and IDirectSoundBuffer8::GetCaps / GetFormat.
    assert_eq!(factory(&mut m, "dsound.dll", "#1", &[0, p + 8, 0]), 0);
    let ds = m.memory.read_u32(p + 8).unwrap();
    let dscaps = p + 256;
    m.memory.write_u32(dscaps, 96).unwrap();
    assert_eq!(method(&mut m, ds, 4, &[dscaps]), 0);
    assert_eq!(m.memory.read_u32(dscaps + 4).unwrap(), 0x0f1f);
    assert_eq!(m.memory.read_u32(dscaps + 16).unwrap(), 1);
    assert_eq!(method(&mut m, ds, 8, &[p + 12]), 0);
    assert_eq!(m.memory.read_u32(p + 12).unwrap(), 2);

    let bdesc = p + 384;
    let wfx = p + 416;
    m.memory.write_u32(bdesc, 20).unwrap();
    m.memory.write_u32(bdesc + 4, 0x80).unwrap();
    m.memory.write_u32(bdesc + 8, 128).unwrap();
    m.memory.write_u32(bdesc + 16, wfx).unwrap();
    m.memory.write_u16(wfx, 1).unwrap();
    m.memory.write_u16(wfx + 2, 2).unwrap();
    m.memory.write_u32(wfx + 4, 22050).unwrap();
    m.memory.write_u16(wfx + 14, 16).unwrap();
    assert_eq!(method(&mut m, ds, 3, &[bdesc, p + 16, 0]), 0);
    let buf = m.memory.read_u32(p + 16).unwrap();
    let bcaps = p + 464;
    m.memory.write_u32(bcaps, 20).unwrap();
    assert_eq!(method(&mut m, buf, 3, &[bcaps]), 0);
    assert_eq!(m.memory.read_u32(bcaps + 8).unwrap(), 128);
    assert_eq!(method(&mut m, buf, 5, &[p + 512, 18, p + 540]), 0);
    assert_eq!(m.memory.read_u32(p + 540).unwrap(), 18);
    assert_eq!(m.memory.read_u32(p + 512 + 4).unwrap(), 22050);
    assert_eq!(m.memory.read_u16(p + 512 + 12).unwrap(), 4);
}

#[test]
fn d3d8_adapter_modes_and_live_fullscreen_backbuffer() {
    let mut m = Machine::load(
        include_bytes!("../../../../../web/public/hello.exe"),
        Config::default(),
    )
    .unwrap();
    m.enable_gpu();
    m.set_resolution(800, 600).unwrap();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d8.dll", "Direct3DCreate8", &[220]);
    let count = method(&mut m, d, 6, &[0]);
    assert!(count >= 4);
    assert_eq!(method(&mut m, d, 6, &[1]), 0);
    assert_ne!(method(&mut m, d, 7, &[0, count, p + 80]), 0);
    assert_eq!(method(&mut m, d, 8, &[0, p + 80]), 0);
    assert_eq!(m.memory.read_u32(p + 80).unwrap(), 800);
    assert_eq!(m.memory.read_u32(p + 84).unwrap(), 600);
    assert_eq!(method(&mut m, d, 15, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(m.take_gpu(), [1, 800, 600]);
    assert_eq!(method(&mut m, dev, 16, &[0, 0, p + 68]), 0);
    let old = m.memory.read_u32(p + 68).unwrap();
    m.set_resolution(1280, 720).unwrap();
    assert_eq!(m.take_gpu(), [1, 1280, 720]);
    assert_eq!(method(&mut m, dev, 41, &[p + 80]), 0);
    assert_eq!(m.memory.read_u32(p + 88).unwrap(), 1280);
    assert_eq!(m.memory.read_u32(p + 92).unwrap(), 720);
    assert_eq!(method(&mut m, dev, 16, &[0, 0, p + 68]), 0);
    let new = m.memory.read_u32(p + 68).unwrap();
    assert_ne!(old, new);
    for (surface, w, h) in [(old, 800, 600), (new, 1280, 720)] {
        assert_eq!(method(&mut m, surface, 8, &[p + 80]), 0);
        assert_eq!(m.memory.read_u32(p + 104).unwrap(), w);
        assert_eq!(m.memory.read_u32(p + 108).unwrap(), h);
        assert_eq!(method(&mut m, surface, 9, &[p + 80, 0, 0]), 0);
        assert_eq!(m.memory.read_u32(p + 80).unwrap(), w * 4);
        assert_eq!(method(&mut m, surface, 10, &[]), 0);
        method(&mut m, surface, 2, &[]);
    }
    // An explicitly sized windowed swap chain keeps its client resolution.
    m.memory.write_u32(p + 28, 1).unwrap();
    assert_eq!(method(&mut m, dev, 14, &[p]), 0);
    assert!(m.take_gpu().ends_with(&[1, 800, 600]));
    m.set_resolution(1024, 768).unwrap();
    assert!(m.take_gpu().is_empty());
    // Invalid fullscreen sizes must not replace the active swap chain.
    m.memory.write_u32(p + 28, 0).unwrap();
    m.memory.write_u32(p, 4096).unwrap();
    m.memory.write_u32(p + 4, 4096).unwrap();
    assert_ne!(method(&mut m, dev, 14, &[p]), 0);
    assert!(m.take_gpu().is_empty());
    assert_eq!(m.desktop_size(), (1024, 768));
    m.memory.write_u32(p, 640).unwrap();
    m.memory.write_u32(p + 4, 480).unwrap();
    assert_eq!(method(&mut m, dev, 14, &[p]), 0);
    assert_eq!(m.desktop_size(), (640, 480));
    assert_eq!(method(&mut m, dev, 2, &[]), 0);
    assert_eq!(m.desktop_size(), (1024, 768));
}

#[test]
fn directdraw_modes_callback_and_primary_pitch() {
    let mut m = Machine::load(
        include_bytes!("../../../../../web/public/hello.exe"),
        Config::default(),
    )
    .unwrap();
    let p = page(&mut m);
    m.set_resolution(1280, 720).unwrap();
    assert_eq!(
        factory(&mut m, "ddraw.dll", "DirectDrawCreateEx", &[0, p, 0, 0]),
        0
    );
    let dd = m.memory.read_u32(p).unwrap();
    let desc = p + 64;
    m.memory.write_u32(desc, 124).unwrap();
    assert_eq!(method(&mut m, dd, 12, &[desc]), 0);
    assert_eq!(m.memory.read_u32(desc + 12).unwrap(), 1280);
    let callback = call(&mut m, "VirtualAlloc", &[0, 4096, 0x3000, 0x40]);
    // ++ctx[0]; ctx[1] = desc->dwWidth; return ctx[0] < 2;
    m.memory
        .write(
            callback,
            &[
                0x8b, 0x54, 0x24, 8, 0xff, 0x02, 0x8b, 0x44, 0x24, 4, 0x8b, 0x40, 12, 0x89, 0x42,
                4, 0x31, 0xc0, 0x83, 0x3a, 2, 0x0f, 0x92, 0xc0, 0xc2, 8, 0,
            ],
        )
        .unwrap();
    let table = m.memory.read_u32(dd).unwrap();
    let enumerate = m.memory.read_u32(table + 8 * 4).unwrap();
    let sp = m.cpu.regs[ESP];
    m.call_guest(enumerate, &[dd, 0, 0, p + 8, callback], Abi::Stdcall)
        .unwrap();
    assert_eq!(m.run_slice(100).unwrap(), State::CallbackReturned(0));
    assert_eq!(m.cpu.regs[ESP], sp);
    assert_eq!(m.memory.read_u32(p + 8).unwrap(), 2);
    assert_eq!(m.memory.read_u32(p + 12).unwrap(), 800);
    // A small owner must not clip an exclusive primary to its client area.
    m.memory
        .write(callback, &[0x31, 0xc0, 0xc2, 16, 0])
        .unwrap();
    m.memory.write(p + 400, b"DDraw\0").unwrap();
    m.memory.write_u32(p + 260, callback).unwrap();
    m.memory.write_u32(p + 256 + 36, p + 400).unwrap();
    let atom = factory(&mut m, "user32.dll", "RegisterClassA", &[p + 256]);
    let create = m.imports.bind("user32.dll", "CreateWindowExA").unwrap();
    m.call_guest(
        create,
        &[0, atom, p + 400, 0x10cf0000, 0, 0, 160, 80, 0, 0, 0, 0],
        Abi::Stdcall,
    )
    .unwrap();
    let State::CallbackReturned(hwnd) = m.run_slice(128).unwrap() else {
        panic!("window not created")
    };
    assert_ne!(hwnd, 0);
    assert_eq!(method(&mut m, dd, 20, &[hwnd, 0x11]), 0);
    assert_eq!(method(&mut m, dd, 21, &[640, 480, 16, 60, 0]), 0);
    assert_eq!(m.desktop_size(), (640, 480));
    m.memory.write_u32(desc + 4, 1).unwrap();
    m.memory.write_u32(desc + 104, 0x200).unwrap();
    assert_eq!(method(&mut m, dd, 6, &[desc, p + 4, 0]), 0);
    let primary = m.memory.read_u32(p + 4).unwrap();
    assert_eq!(method(&mut m, primary, 25, &[0, desc, 0, 0]), 0);
    assert_eq!(m.memory.read_u32(desc + 16).unwrap(), 640 * 2);
    assert!(m.set_resolution(800, 600).is_err());
    assert_eq!(m.desktop_size(), (640, 480));
    let data = m.memory.read_u32(desc + 36).unwrap();
    m.memory
        .write_u16(data + 640 * 480 * 2 - 2, 0xf800)
        .unwrap();
    assert_eq!(method(&mut m, primary, 32, &[0]), 0);
    let (w, h, rgba) = m.framebuffer().unwrap();
    assert_eq!((w, h), (640, 480));
    assert_eq!(&rgba[rgba.len() - 4..], &[255, 0, 0, 255]);
    assert_eq!(method(&mut m, dd, 19, &[]), 0);
    assert_eq!(m.desktop_size(), (1280, 720));
    assert_eq!(method(&mut m, primary, 22, &[desc]), 0);
    assert_eq!(m.memory.read_u32(desc + 16).unwrap(), 1280 * 4);
}

#[test]
fn d3d9_event_query_drains_draws_before_signaling() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    for (off, v) in [(0, 640), (4, 480), (24, 1), (32, 1)] {
        m.memory.write_u32(p + off, v).unwrap();
    }
    assert_eq!(method(&mut m, d, 16, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, dev, 118, &[8, 0]), 0x8876086a);
    m.set_gpu_reader(|cmds, id, rect| {
        assert!(!cmds.is_empty());
        assert_eq!(id, 0);
        assert_eq!(rect, [0, 0, 1, 1]);
        Some(vec![0; 4])
    });
    assert_eq!(method(&mut m, dev, 118, &[8, 0]), 0);
    assert_eq!(method(&mut m, dev, 118, &[9, p]), 0x8876086a);
    assert_eq!(m.memory.read_u32(p).unwrap(), 0);
    assert_eq!(method(&mut m, dev, 118, &[8, p]), 0);
    let q = m.memory.read_u32(p).unwrap();
    assert_eq!(method(&mut m, q, 4, &[]), 8);
    assert_eq!(method(&mut m, q, 5, &[]), 4);
    assert_eq!(method(&mut m, q, 6, &[2]), 0x8876086c);
    assert_eq!(method(&mut m, q, 6, &[1]), 0);
    assert!(m.take_gpu().is_empty());
    assert_eq!(method(&mut m, q, 7, &[0, 0, 1]), 0);
    assert_eq!(method(&mut m, q, 7, &[p, 1, 0]), 0x8876086c);
    assert_eq!(method(&mut m, q, 7, &[p, 4, 0]), 0);
    assert_eq!(m.memory.read_u32(p).unwrap(), 1);
    assert_eq!(method(&mut m, dev, 2, &[]), 1);
    assert_eq!(method(&mut m, q, 2, &[]), 0);
}

// Exercise guest-facing slot numbers and stdcall cleanup independently of
// the Rust method names. Offsets refer to 32-bit D3D9 structures.
#[test]
fn d3d9_modes_device_reset_and_fixed_function_triangle() {
    let mut m = Machine::load(
        include_bytes!("../../../../../web/public/hello.exe"),
        Config::default(),
    )
    .unwrap();
    m.enable_gpu();
    let p = page(&mut m);
    let bad = 0x8876_086c;
    assert_eq!(factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[0]), 0);
    let d = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    assert_eq!(method(&mut m, d, 4, &[]), 1);
    let count = method(&mut m, d, 6, &[0, 22]);
    assert!(count > 0);
    assert_eq!(method(&mut m, d, 7, &[0, 22, count, p]), bad);
    assert_eq!(method(&mut m, d, 7, &[0, 22, 0, p]), 0);
    assert_eq!(m.memory.read_u32(p + 12).unwrap(), 22);
    m.memory.write_u32(p + 304, 0xdeadbeef).unwrap();
    assert_eq!(method(&mut m, d, 14, &[0, 1, p]), 0);
    assert_eq!(m.memory.read_u32(p + 196).unwrap(), 0xfffe0300);
    assert_eq!(m.memory.read_u32(p + 204).unwrap(), 0xffff0300);
    assert_eq!(m.memory.read_u32(p + 240).unwrap(), 4);
    assert_eq!(m.memory.read_u32(p + 300).unwrap(), 512);
    assert_eq!(m.memory.read_u32(p + 304).unwrap(), 0xdeadbeef);
    m.memory.bytes_mut(p, 56).unwrap().fill(0);
    for (off, v) in [(0, 800), (4, 600), (24, 1), (32, 1)] {
        m.memory.write_u32(p + off, v).unwrap();
    }
    let desktop = m.display.current;
    assert_eq!(method(&mut m, d, 16, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, d, 2, &[]), 1);
    assert!(m.display.current == desktop);
    assert_eq!(m.take_gpu(), [1, 800, 600]);
    assert_eq!(method(&mut m, dev, 18, &[0, 0, 0, p + 68]), 0);
    let back = m.memory.read_u32(p + 68).unwrap();
    assert_eq!(method(&mut m, back, 12, &[p + 72]), 0);
    assert_eq!(m.memory.read_u32(p + 72 + 16).unwrap(), 0);
    assert_eq!(m.memory.read_u32(p + 72 + 24).unwrap(), 800);
    assert_eq!(method(&mut m, back, 2, &[]), 1);
    m.memory.write_u32(p, 640).unwrap();
    assert_eq!(method(&mut m, dev, 16, &[p]), 0);
    assert_eq!(m.take_gpu(), [5, back, 1, 640, 600]);
    assert_eq!(method(&mut m, dev, 69, &[0, 5, 2]), 0);
    assert_eq!(method(&mut m, dev, 68, &[0, 5, p + 128]), 0);
    assert_eq!(m.memory.read_u32(p + 128).unwrap(), 2);
    assert_eq!(method(&mut m, dev, 89, &[0x44]), 0);
    for (i, (x, y)) in [(1.0f32, 1.0f32), (1., 99.), (99., 99.)].iter().enumerate() {
        for (k, v) in [x.to_bits(), y.to_bits(), 0, 1f32.to_bits(), 0xff223344]
            .into_iter()
            .enumerate()
        {
            m.memory
                .write_u32(p + 256 + (20 * i + 4 * k) as u32, v)
                .unwrap();
        }
    }
    assert_eq!(method(&mut m, dev, 43, &[0, 0, 1, 0xff112233, 0, 0]), 0);
    assert_eq!(method(&mut m, dev, 41, &[]), 0);
    assert_eq!(method(&mut m, dev, 83, &[4, 1, p + 256, 20]), 0);
    assert_eq!(method(&mut m, dev, 42, &[]), 0);
    assert_eq!(method(&mut m, dev, 17, &[0; 4]), 0);
    let cmds = m.take_gpu();
    assert_eq!(cmds[..8], [2, 1, 0xff112233, 0, 0, 0, 640, 600]);
    assert_eq!(cmds[8..12], [7, 4, 3, 0]);
    assert_eq!(cmds[8 + 41 + 4], 0xff223344);
    assert_eq!(cmds.last(), Some(&3));
    assert_eq!(m.frame_count(), 1);
    assert_eq!(method(&mut m, dev, 2, &[]), 0);
}

#[test]
fn d3d9_resource_slots_lifetimes_offsets_and_signed_base() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    assert_eq!(method(&mut m, d, 16, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, dev, 23, &[2, 2, 1, 0, 21, 1, p + 68, 0]), 0);
    let tex = m.memory.read_u32(p + 68).unwrap();
    assert_eq!(method(&mut m, tex, 18, &[0, p + 72]), 0);
    let surf = m.memory.read_u32(p + 72).unwrap();
    assert_eq!(method(&mut m, surf, 13, &[p + 76, 0, 0]), 0);
    assert_eq!(m.memory.read_u32(p + 76).unwrap(), 8);
    assert_eq!(method(&mut m, surf, 14, &[]), 0);
    assert_eq!(method(&mut m, surf, 2, &[]), 0);
    assert_eq!(method(&mut m, dev, 65, &[0, tex]), 0);
    assert_eq!(method(&mut m, tex, 2, &[]), 1);
    assert_eq!(method(&mut m, dev, 65, &[0, 0]), 0);
    assert_eq!(method(&mut m, dev, 26, &[64, 0, 0x44, 0, p + 84, 0]), 0);
    assert_eq!(method(&mut m, dev, 27, &[6, 0, 101, 0, p + 88, 0]), 0);
    let vb = m.memory.read_u32(p + 84).unwrap();
    let ib = m.memory.read_u32(p + 88).unwrap();
    for b in [vb, ib] {
        assert_eq!(method(&mut m, b, 11, &[0, 0, p + 92, 0]), 0);
        let data = m.memory.read_u32(p + 92).unwrap();
        if b == ib {
            m.memory.write(data, &[1, 0, 2, 0, 3, 0]).unwrap();
        } else {
            assert_eq!(data % 16, 0, "vertex buffer lock base");
            m.memory.write_u32(data + 4 + 16, 0xffabcdef).unwrap();
        }
        assert_eq!(method(&mut m, b, 12, &[]), 0);
    }
    assert_eq!(method(&mut m, dev, 89, &[0x44]), 0);
    assert_eq!(method(&mut m, dev, 100, &[0, vb, 4, 20]), 0);
    assert_eq!(method(&mut m, dev, 104, &[ib]), 0);
    assert_eq!(method(&mut m, vb, 2, &[]), 1);
    assert_eq!(method(&mut m, ib, 2, &[]), 1);
    m.take_gpu();
    assert_eq!(method(&mut m, dev, 82, &[4, u32::MAX, 1, 3, 0, 1]), 0);
    assert_eq!(m.take_gpu()[45], 0xffabcdef);
    assert_eq!(method(&mut m, dev, 82, &[4, 0, 1, 3, 0, 1]), 0x8876086c);
    assert_eq!(
        method(&mut m, dev, 82, &[4, 0, 1, 3, u32::MAX, 1]),
        0x8876086c
    );
    assert_eq!(method(&mut m, dev, 2, &[]), 0);
    // Destroying the old device must drop its bindings exactly once.
    assert_eq!(method(&mut m, d, 16, &[0, 1, 0, 32, p, p + 64]), 0);
    let fresh = m.memory.read_u32(p + 64).unwrap();
    assert_eq!(method(&mut m, fresh, 2, &[]), 0);
    assert_eq!(method(&mut m, d, 2, &[]), 0);
}

#[test]
fn d3d9ex_interfaces_msaa_reset_and_release() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let out = p + 64;
    let iid = p + 128;
    let invalid = 0x8876_086c;
    let base = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    m.memory
        .write(iid, &0x41721702fc690c408ff193a44df6861du128.to_be_bytes())
        .unwrap();
    assert_eq!(method(&mut m, base, 0, &[iid, out]), 0x80004002);
    assert_eq!(method(&mut m, base, 2, &[]), 0);
    assert_eq!(
        factory(&mut m, "d3d9.dll", "Direct3DCreate9Ex", &[32, out]),
        0
    );
    let root = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, root, 0, &[iid, out]), 0);
    assert_eq!(method(&mut m, root, 2, &[]), 1);
    assert_eq!(method(&mut m, root, 11, &[0, 1, 22, 1, 4, out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), 1);
    assert_eq!(
        method(&mut m, root, 11, &[0, 1, 22, 1, 16, out]),
        0x8876086a
    );
    m.memory.write_u32(p + 160, 12).unwrap();
    m.memory.write_u32(p + 164, 22).unwrap();
    m.memory.write_u32(p + 192, 24).unwrap();
    assert!(method(&mut m, root, 17, &[0, p + 160]) > 0);
    assert_eq!(method(&mut m, root, 18, &[0, p + 160, 0, p + 192]), 0);
    assert_eq!(m.memory.read_u32(p + 208).unwrap(), 22);
    for (offset, value) in [(0, 320), (4, 240), (16, 4), (24, 1), (32, 1)] {
        m.memory.write_u32(p + offset, value).unwrap();
    }
    assert_eq!(
        method(&mut m, root, 20, &[0, 1, 0, 32, p, p + 192, out]),
        invalid
    );
    assert_eq!(method(&mut m, root, 20, &[0, 1, 0, 32, p, 0, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    assert_eq!(m.take_gpu(), [1, 320, 240, 9, 4]);
    assert_eq!(method(&mut m, dev, 18, &[0, 0, 0, out]), 0);
    let old = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, old, 13, &[out, 0, 0]), invalid);
    assert_eq!(method(&mut m, dev, 121, &[0; 5]), 0);
    assert_eq!(m.take_gpu(), [3]);
    m.memory.write_u32(p + 16, 0).unwrap();
    assert_eq!(method(&mut m, dev, 132, &[p, 0]), 0);
    assert_eq!(m.take_gpu(), [1, 320, 240]);
    assert_eq!(method(&mut m, old, 12, &[p + 256]), 0);
    assert_eq!(m.memory.read_u32(p + 272).unwrap(), 4);
    assert_eq!(method(&mut m, old, 2, &[]), 0);
    assert_eq!(method(&mut m, dev, 26, &[60, 0, 0x44, 0, out, 0]), 0);
    let vb = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 100, &[0, vb, 0, 20]), 0);
    assert_eq!(method(&mut m, dev, 89, &[0x44]), 0);
    assert_eq!(method(&mut m, dev, 83, &[4, 1, p + 512, 20]), 0);
    assert_eq!(method(&mut m, vb, 2, &[]), 0);
    assert_eq!(method(&mut m, dev, 2, &[]), 0);
    assert_eq!(method(&mut m, root, 2, &[]), 0);
}

#[test]
fn shader9_checked_tokens_constants_and_bindings() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let root = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    let src = p + 128;
    let size = p + 256;
    let dst = p + 512;
    let bad = 0x8876086c;
    assert_eq!(method(&mut m, root, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    let ps = [0xffff0200u32, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff];
    for (i, &word) in ps.iter().enumerate() {
        m.memory.write_u32(src + 4 * i as u32, word).unwrap();
    }
    for (idx, malformed) in [
        (0, 0xffff0400),
        (1, 0x7ffffffe),
        (1, 0x03000001),
        (2, 0x80000800),
        (3, 0xa0e40020),
        (3, 0xa0e42000),
        (4, 0x020000ff),
    ] {
        let addr = src + idx * 4;
        m.memory.write_u32(addr, malformed).unwrap();
        assert_eq!(method(&mut m, dev, 106, &[src, out]), bad);
        assert_eq!(m.memory.read_u32(out).unwrap(), 0);
        m.memory.write_u32(addr, ps[idx as usize]).unwrap();
    }
    assert_eq!(method(&mut m, dev, 91, &[src, out]), bad);
    assert_eq!(method(&mut m, dev, 106, &[src, out]), 0);
    let ps = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, ps, 4, &[0, size]), 0);
    assert_eq!(m.memory.read_u32(size).unwrap(), 20);
    m.memory.write_u32(size, 16).unwrap();
    assert_eq!(method(&mut m, ps, 4, &[dst, size]), bad);
    assert_eq!(method(&mut m, ps, 4, &[dst, size]), 0);
    assert_eq!(
        m.memory.bytes(dst, 20).unwrap(),
        m.memory.bytes(src, 20).unwrap()
    );
    assert_eq!(method(&mut m, dev, 109, &[223, src, 2]), bad);
    assert_eq!(method(&mut m, dev, 109, &[u32::MAX, src, 1]), bad);
    assert_eq!(method(&mut m, dev, 109, &[31, src, 1]), 0);
    assert_eq!(method(&mut m, dev, 110, &[31, dst + 64, 1]), 0);
    assert_eq!(
        m.memory.bytes(dst + 64, 16).unwrap(),
        m.memory.bytes(src, 16).unwrap()
    );
    assert_eq!(method(&mut m, dev, 92, &[ps]), bad);
    assert_eq!(method(&mut m, dev, 107, &[ps]), 0);
    assert_eq!(method(&mut m, dev, 108, &[out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), ps);
    assert_eq!(method(&mut m, ps, 2, &[]), 2);
    assert_eq!(method(&mut m, dev, 16, &[p]), 0);
    assert_eq!(method(&mut m, dev, 108, &[out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    assert_eq!(method(&mut m, ps, 2, &[]), 0);
}

#[test]
fn declaration9_roundtrip_binding_and_stride_validation() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    assert_eq!(method(&mut m, d, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    let bad = 0x8876086c;
    let data = p + 128;
    let raw = [
        0, 0, 0, 0, 4, 0, 10, 0, 0, 0, 8, 0, 3, 0, 9, 0, 255, 0, 0, 0, 17, 0, 0, 0,
    ];
    for (at, value) in [(0, 1), (6, 12), (10, 0), (10, 5), (16, 0)] {
        m.memory.write(data, &raw).unwrap();
        m.memory.write_u8(data + at, value).unwrap();
        assert_eq!(method(&mut m, dev, 86, &[data, out]), bad);
        assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    }
    m.memory.write(data, &raw).unwrap();
    assert_eq!(method(&mut m, dev, 86, &[data, out]), 0);
    let decl = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, decl, 4, &[0, out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), 3);
    m.memory.write(data, &[0; 24]).unwrap();
    assert_eq!(method(&mut m, decl, 4, &[data, out]), 0);
    assert_eq!(m.memory.bytes(data, 24).unwrap(), raw);
    assert_eq!(method(&mut m, dev, 87, &[decl]), 0);
    assert_eq!(method(&mut m, decl, 2, &[]), 1);
    assert_eq!(method(&mut m, dev, 88, &[out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), decl);
    assert_eq!(method(&mut m, dev, 90, &[out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    assert_eq!(method(&mut m, dev, 83, &[4, 1, p + 512, 20]), bad);
    assert_eq!(method(&mut m, dev, 83, &[4, 1, p + 512, 24]), 0);
    assert_eq!(method(&mut m, dev, 89, &[0x44]), 0);
    assert_eq!(method(&mut m, decl, 2, &[]), 0);
    assert_eq!(method(&mut m, dev, 87, &[decl]), bad);
}

#[test]
fn texture9_full_chain_npot_dxt_lock_ownership_and_copy() {
    let mut m = machine();
    let p = page(&mut m);
    let d = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    let bad = 0x8876086c;
    assert_eq!(method(&mut m, d, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 23, &[9, 5, 5, 0, 21, 1, out, 0]), bad);
    for fmt in [21, 0x31545844, 0x35545844] {
        assert_eq!(method(&mut m, dev, 23, &[9, 5, 0, 0, fmt, 2, out, 0]), 0);
        let tex = m.memory.read_u32(out).unwrap();
        assert_eq!(method(&mut m, tex, 13, &[]), 4);
        assert_eq!(method(&mut m, tex, 17, &[4, out]), bad);
        assert_eq!(method(&mut m, tex, 19, &[4, out, 0, 0]), bad);
        let mut next = None;
        for (level, (w, h)) in [(9, 5), (4, 2), (2, 1), (1, 1)].into_iter().enumerate() {
            let l = level as u32;
            assert_eq!(method(&mut m, tex, 17, &[l, out]), 0);
            assert_eq!(m.memory.read_u32(out + 24).unwrap(), w);
            assert_eq!(m.memory.read_u32(out + 28).unwrap(), h);
            assert_eq!(method(&mut m, tex, 19, &[l, out, 0, 0]), 0);
            let base = m.memory.read_u32(out + 4).unwrap();
            if let Some(expected) = next {
                assert_eq!(base, expected);
            }
            let (pitch, rows) = if fmt == 21 {
                (4 * w, h)
            } else {
                (
                    w.div_ceil(4) * if fmt == 0x31545844 { 8 } else { 16 },
                    h.div_ceil(4),
                )
            };
            assert_eq!(m.memory.read_u32(out).unwrap(), pitch);
            next = Some(base + pitch * rows);
            m.memory.write_u32(base, 0x12340000 + l).unwrap();
        }
        assert_eq!(method(&mut m, tex, 18, &[2, out]), 0);
        let view = m.memory.read_u32(out).unwrap();
        assert_eq!(method(&mut m, view, 13, &[out, 0, 0]), bad);
        for level in 0..4 {
            assert_eq!(method(&mut m, tex, 20, &[level]), 0);
        }
        assert_eq!(method(&mut m, view, 13, &[out, 0, 0]), 0);
        assert_eq!(method(&mut m, tex, 19, &[2, out, 0, 0]), bad);
        assert_eq!(method(&mut m, view, 14, &[]), 0);
        assert_eq!(method(&mut m, dev, 23, &[9, 5, 4, 0, fmt, 0, out, 0]), 0);
        let dst = m.memory.read_u32(out).unwrap();
        assert_eq!(method(&mut m, dev, 31, &[tex, dst]), 0);
        assert_eq!(method(&mut m, dst, 19, &[3, out, 0, 0]), 0);
        let data = m.memory.read_u32(out + 4).unwrap();
        assert_eq!(m.memory.read_u32(data).unwrap(), 0x12340003);
        assert_eq!(method(&mut m, dst, 20, &[3]), 0);
        assert_eq!(method(&mut m, dst, 2, &[]), 0);
        assert_eq!(method(&mut m, tex, 2, &[]), 1);
        assert_eq!(method(&mut m, view, 2, &[]), 0);
    }
}

#[test]
fn shader9_banks_are_independent_checked_and_reset() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let root = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    assert_eq!(method(&mut m, root, 16, &[0, 1, 0, 32, p, p + 64]), 0);
    let dev = m.memory.read_u32(p + 64).unwrap();
    let q = p + 512;
    let invalid = 0x8876086c;
    let banks = [
        (94, 255, 16),
        (109, 223, 16),
        (96, 15, 16),
        (111, 15, 16),
        (98, 15, 4),
        (113, 15, 4),
    ];
    for (set, last, bytes) in banks {
        m.memory.bytes_mut(q, bytes).unwrap().fill(0x80 | set as u8);
        assert_eq!(method(&mut m, dev, set, &[last, q, 1]), 0);
        assert_eq!(method(&mut m, dev, set, &[last, q, 2]), invalid);
        assert_eq!(method(&mut m, dev, set + 1, &[u32::MAX, q, 1]), invalid);
    }
    for reset in [false, true] {
        if reset {
            assert_eq!(method(&mut m, dev, 16, &[p]), 0);
        }
        for (set, last, bytes) in banks {
            m.memory.bytes_mut(q, 20).unwrap().fill(42);
            assert_eq!(method(&mut m, dev, set + 1, &[last, q, 1]), 0);
            let expect = if reset { 0 } else { 0x80 | set as u8 };
            assert_eq!(m.memory.bytes(q, bytes).unwrap(), vec![expect; bytes]);
            assert_eq!(m.memory.read_u32(q + bytes as u32).unwrap(), 0x2a2a2a2a);
        }
    }
}

#[test]
fn shader9_rejects_malformed_flow_and_unreadable_operands() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let root = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    assert_eq!(method(&mut m, root, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    let bad = 0x8876086c;
    let create = |m: &mut Machine, suffix: &[u32]| {
        // A complete color write before the malformed instruction must not
        // allow a truncated or recursive program through the decoder.
        let words = [0xffff0300, 0x02000001, 0x800f0800, 0xa0e40000];
        for (i, t) in words
            .into_iter()
            .chain(suffix.iter().copied())
            .chain([0xffff])
            .enumerate()
        {
            m.memory.write_u32(p + 128 + 4 * i as u32, t).unwrap();
        }
        method(m, dev, 106, &[p + 128, out])
    };
    for suffix in [
        &[0x01000028, 0xe0e40800][..], // if without endif
        &[42],
        &[44],
        &[43],                         // else, break, endif outside their blocks
        &[0x01000026, 0xf0e40000, 29], // rep / endloop mismatch
        &[0x01000019, 0xa0e41000],     // call without a label
        &[
            0x01000019, 0xa0e41000, 28, 0x0100001e, 0xa0e41000, 0x01000019, 0xa0e41000, 28,
        ],
        &[0x02000001, 0x800f0800, 0xa0e400e0], // c224
        &[0x03000042, 0x800f0000, 0x80e40000, 0xa0e40800], // sampler with no dcl
        &[0x0200001f, 0x90000000, 0xa00f0810], // s16
        &[0x7ffffffe],
    ] {
        assert_eq!(create(&mut m, suffix), bad, "{suffix:x?}");
        assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    }
    assert_eq!(method(&mut m, dev, 106, &[u32::MAX - 1, out]), bad);
    assert_eq!(
        create(
            &mut m,
            &[0x05000030, 0xf00f0000, 2, 0, 1, 0, 0x0200001b, 0xf0e40800, 0xf0e40000, 44, 29]
        ),
        0
    );
}

#[test]
fn shader9_mrt_ownership_and_sampler_boundaries() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let root = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    for (i, word) in [320, 240, 0, 1, 0, 0, 1, 0, 1].into_iter().enumerate() {
        m.memory.write_u32(p + i as u32 * 4, word).unwrap();
    }
    assert_eq!(method(&mut m, root, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 7, &[p + 128]), 0);
    for (off, val) in [(196, 0xfffe0300), (204, 0xffff0300), (240, 4)] {
        assert_eq!(m.memory.read_u32(p + 128 + off).unwrap(), val);
    }
    let bad = 0x8876086c;
    assert_eq!(method(&mut m, dev, 23, &[320, 240, 1, 1, 21, 0, out, 0]), 0);
    let tex = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, tex, 18, &[0, out]), 0);
    let surf = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 37, &[3, surf]), 0);
    assert_eq!(method(&mut m, dev, 37, &[2, surf]), bad);
    assert_eq!(method(&mut m, dev, 37, &[4, surf]), bad);
    assert_eq!(method(&mut m, dev, 38, &[3, out]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), surf);
    assert_eq!(method(&mut m, surf, 2, &[]), 2);
    assert_eq!(method(&mut m, dev, 37, &[3, 0]), 0);
    assert_eq!(method(&mut m, dev, 38, &[3, out]), 0x88760866);
    assert_eq!(m.memory.read_u32(out).unwrap(), 0);
    assert_eq!(method(&mut m, surf, 2, &[]), 0);
    for unit in [15, 257, 260] {
        assert_eq!(method(&mut m, dev, 65, &[unit, tex]), 0);
        assert_eq!(method(&mut m, dev, 69, &[unit, 5, 2]), 0);
        assert_eq!(method(&mut m, dev, 68, &[unit, 5, out]), 0);
        assert_eq!(m.memory.read_u32(out).unwrap(), 2);
    }
    for unit in [16, 256, 261, u32::MAX] {
        assert_eq!(method(&mut m, dev, 65, &[unit, tex]), bad);
        assert_eq!(method(&mut m, dev, 69, &[unit, 5, 2]), bad);
    }
    assert_eq!(method(&mut m, dev, 16, &[p]), 0);
    assert_eq!(method(&mut m, tex, 2, &[]), 0);
}

#[test]
fn d3d9_cube_faces_volume_slices_and_view_locks() {
    let mut m = machine();
    let p = page(&mut m);
    let root = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    let lock = p + 128;
    let bad = 0x8876086c;
    assert_eq!(method(&mut m, root, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 25, &[4, 0, 0, 21, 1, out, 0]), 0);
    let cube = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, cube, 13, &[]), 3);
    assert_eq!(method(&mut m, cube, 10, &[]), 5);
    assert_eq!(method(&mut m, cube, 18, &[6, 0, out]), bad);
    assert_eq!(method(&mut m, cube, 18, &[5, 1, out]), 0);
    let face = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, face, 13, &[lock, 0, 0]), 0);
    let f = m.memory.read_u32(lock + 4).unwrap();
    assert_eq!(m.memory.read_u32(lock).unwrap(), 8);
    assert_eq!(method(&mut m, cube, 19, &[5, 1, lock, 0, 0]), bad);
    assert_eq!(method(&mut m, cube, 19, &[4, 1, lock, 0, 0]), 0);
    assert_eq!(m.memory.read_u32(lock + 4).unwrap() + 16, f);
    assert_eq!(method(&mut m, cube, 20, &[4, 1]), 0);
    assert_eq!(method(&mut m, cube, 20, &[5, 1]), bad);
    assert_eq!(method(&mut m, face, 14, &[]), 0);
    assert_eq!(method(&mut m, cube, 2, &[]), 1);
    assert_eq!(method(&mut m, face, 2, &[]), 0);
    assert_eq!(method(&mut m, dev, 24, &[4, 2, 8, 0, 0, 21, 1, out, 0]), 0);
    let volume = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, volume, 13, &[]), 4);
    assert_eq!(method(&mut m, volume, 10, &[]), 4);
    assert_eq!(method(&mut m, volume, 18, &[1, out]), 0);
    let view = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, view, 8, &[lock]), 0);
    for (i, val) in [21, 2, 0, 1, 2, 1, 4].iter().enumerate() {
        assert_eq!(m.memory.read_u32(lock + 4 * i as u32).unwrap(), *val);
    }
    assert_eq!(method(&mut m, volume, 19, &[0, lock, 0, 0]), 0);
    let base = m.memory.read_u32(lock + 8).unwrap();
    assert_eq!(m.memory.read_u32(lock).unwrap(), 16);
    assert_eq!(m.memory.read_u32(lock + 4).unwrap(), 32);
    assert_eq!(method(&mut m, volume, 20, &[0]), 0);
    let bounds = p + 200;
    for (i, v) in [1, 0, 2, 1, 3, 5].into_iter().enumerate() {
        m.memory.write_u32(bounds + 4 * i as u32, v).unwrap();
    }
    assert_eq!(method(&mut m, view, 9, &[lock, bounds, 0]), bad);
    m.memory.write_u32(bounds + 20, 4).unwrap();
    assert_eq!(method(&mut m, view, 9, &[lock, bounds, 0]), 0);
    assert_eq!(m.memory.read_u32(lock + 8).unwrap(), base + 256 + 24 + 4);
    assert_eq!(method(&mut m, volume, 19, &[1, lock, 0, 0]), bad);
    assert_eq!(method(&mut m, view, 10, &[]), 0);
    assert_eq!(method(&mut m, volume, 2, &[]), 1);
    assert_eq!(method(&mut m, view, 2, &[]), 0);
}

#[test]
fn shader9_streams_validate_offsets_and_intersect_vertex_bounds() {
    let mut m = machine();
    m.enable_gpu();
    let p = page(&mut m);
    let root = factory(&mut m, "d3d9.dll", "Direct3DCreate9", &[32]);
    let out = p + 64;
    let bad = 0x8876086c;
    assert_eq!(method(&mut m, root, 16, &[0, 1, 0, 32, p, out]), 0);
    let dev = m.memory.read_u32(out).unwrap();
    let raw = [
        0, 0, 0, 0, 2, 0, 0, 0, 15, 0, 0, 0, 4, 0, 10, 0, 255, 0, 0, 0, 17, 0, 0, 0,
    ];
    m.memory.write(p + 128, &raw).unwrap();
    assert_eq!(method(&mut m, dev, 86, &[p + 128, out]), 0);
    let decl = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 87, &[decl]), 0);
    let code = [
        0xfffe0300, 0x0200001f, 0x80000000, 0x900f0000, 0x0200001f, 0x8000000a, 0x900f0001,
        0x0200001f, 0x80000000, 0xe00f0000, 0x0200001f, 0x8000000a, 0xe00f0001, 0x02000001,
        0xe00f0000, 0x90e40000, 0x02000001, 0xe00f0001, 0x90e40001, 0xffff,
    ];
    for (i, v) in code.into_iter().enumerate() {
        m.memory.write_u32(p + 128 + 4 * i as u32, v).unwrap();
    }
    assert_eq!(method(&mut m, dev, 91, &[p + 128, out]), 0);
    let shader = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 92, &[shader]), 0);
    assert_eq!(method(&mut m, dev, 26, &[48, 0, 0, 0, out, 0]), 0);
    let pos = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, dev, 26, &[16, 0, 0, 0, out, 0]), 0);
    let colors = m.memory.read_u32(out).unwrap();
    assert_eq!(method(&mut m, colors, 11, &[0, 0, out, 0]), 0);
    let bytes = m.memory.read_u32(out).unwrap();
    m.memory.write_u32(bytes + 4, 0xff00ff00).unwrap();
    m.memory.write_u32(bytes + 12, 0xffff0000).unwrap();
    assert_eq!(method(&mut m, colors, 12, &[]), 0);
    assert_eq!(method(&mut m, dev, 100, &[0, pos, 0, 12]), 0);
    assert_eq!(method(&mut m, dev, 100, &[16, colors, 4, 4]), bad);
    assert_eq!(method(&mut m, dev, 81, &[4, 0, 1]), bad);
    assert_eq!(method(&mut m, dev, 100, &[15, colors, 4, 4]), 0);
    assert_eq!(method(&mut m, dev, 101, &[15, out, out + 4, out + 8]), 0);
    assert_eq!(m.memory.read_u32(out).unwrap(), colors);
    assert_eq!(m.memory.read_u32(out + 4).unwrap(), 4);
    assert_eq!(m.memory.read_u32(out + 8).unwrap(), 4);
    assert_eq!(method(&mut m, colors, 2, &[]), 2);
    m.take_gpu();
    assert_eq!(method(&mut m, dev, 81, &[4, 1, 1]), bad); // last color would overrun
    assert_eq!(method(&mut m, dev, 83, &[4, 1, p + 512, 12]), bad);
    assert!(m.take_gpu().is_empty());
    assert_eq!(method(&mut m, dev, 81, &[4, 0, 1]), 0);
    let cmd = m.take_gpu();
    let one = 1f32.to_bits();
    assert_eq!(&cmd[..3], &[17, 0x204, 3]);
    assert_eq!(&cmd[45..49], &[0, one, 0, one]);
    assert_eq!(&cmd[61..65], &[one, 0, 0, one]);
    assert_eq!(method(&mut m, dev, 16, &[p]), 0);
    assert_eq!(method(&mut m, colors, 2, &[]), 0);
    assert_eq!(method(&mut m, pos, 2, &[]), 0);
}

#[test]
fn directinput_mouse_accumulates_motion_and_reads_buttons_independently() {
    let mut m = machine();
    let p = page(&mut m);
    m.memory
        .write(p, &0x308079bf3a48a24daa995d64ed369700u128.to_be_bytes())
        .unwrap();
    assert_eq!(
        factory(
            &mut m,
            "dinput8.dll",
            "DirectInput8Create",
            &[0, 0x800, p, p + 16, 0]
        ),
        0
    );
    let input = m.memory.read_u32(p + 16).unwrap();
    m.memory
        .write(p, &0x601b1d6fa0d5cf11bfc7444553540000u128.to_be_bytes())
        .unwrap();
    assert_eq!(method(&mut m, input, 3, &[p, p + 20, 0]), 0);
    let mouse = m.memory.read_u32(p + 20).unwrap();
    assert_eq!(method(&mut m, input, 3, &[p, p + 24, 0]), 0);
    let second = m.memory.read_u32(p + 24).unwrap();
    let out = p + 64;
    for (device, size) in [(mouse, 16), (second, 20)] {
        m.memory.write_u32(p + 12, size).unwrap();
        assert_eq!(method(&mut m, device, 11, &[p]), 0);
        assert_eq!(method(&mut m, device, 7, &[]), 0);
    }
    m.mouse_motion(34, -21);
    m.mouse_delta([-2, 4, -120]);
    m.win.keys[0] = (1 << 2) | (1 << 6);
    assert_ne!(method(&mut m, mouse, 9, &[20, out]), 0);
    for (device, size) in [(mouse, 16), (second, 20)] {
        assert_eq!(method(&mut m, device, 9, &[size, out]), 0);
        assert_eq!(m.memory.read_u32(out).unwrap(), 32);
        assert_eq!(m.memory.read_u32(out + 4).unwrap() as i32, -17);
        assert_eq!(m.memory.read_u32(out + 8).unwrap() as i32, -120);
        assert_eq!(m.memory.read_u32(out + 12).unwrap(), 0x8000);
        if size == 20 {
            assert_eq!(m.memory.read_u32(out + 16).unwrap(), 0x80);
        }
        assert_eq!(method(&mut m, device, 9, &[size, out]), 0);
        assert_eq!(m.memory.bytes(out, 12).unwrap(), [0; 12]);
        assert_eq!(m.memory.read_u32(out + 12).unwrap(), 0x8000);
        assert_eq!(method(&mut m, device, 8, &[]), 0);
        assert_ne!(method(&mut m, device, 9, &[size, out]), 0);
        assert_eq!(method(&mut m, device, 2, &[]), 0);
    }
}
