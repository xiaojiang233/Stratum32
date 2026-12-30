use super::*;

fn api(m: &mut Machine, dll: &str, name: &str, a: &[u32]) -> u32 {
    let sp = m.cpu.regs[ESP];
    let thunk = m.imports.bind(dll, name).unwrap();
    for &x in a.iter().rev() {
        m.cpu.push(&mut m.memory, x).unwrap();
    }
    m.cpu.push(&mut m.memory, 0x12345678).unwrap();
    m.cpu.eip = thunk;
    m.step().unwrap();
    assert_eq!((m.cpu.eip, m.cpu.regs[ESP]), (0x12345678, sp), "{name}");
    m.cpu.regs[EAX]
}
fn gl(m: &mut Machine, n: &str, a: &[u32]) -> u32 {
    api(m, "opengl32.dll", n, a)
}
fn setup(m: &mut Machine, p: u32) -> (u32, u32) {
    m.enable_gpu();
    let dc = api(m, "user32.dll", "GetDC", &[0]);
    assert_eq!(
        api(m, "gdi32.dll", "DescribePixelFormat", &[dc, 1, 40, p]),
        1
    );
    assert_eq!(m.memory.read_u32(p).unwrap(), 0x10028);
    assert_eq!(api(m, "gdi32.dll", "ChoosePixelFormat", &[dc, p]), 1);
    assert_eq!(api(m, "gdi32.dll", "SetPixelFormat", &[dc, 1, p]), 1);
    assert_eq!(api(m, "gdi32.dll", "SetPixelFormat", &[dc, 1, p]), 0);
    let rc = gl(m, "wglCreateContext", &[dc]);
    assert_ne!(rc, 0);
    assert_eq!(gl(m, "wglMakeCurrent", &[dc, rc]), 1);
    (dc, rc)
}
#[test]
fn wgl_lifetimes_extensions_matrix_stack_and_present() {
    let mut m = machine();
    let p = 0x16000;
    let (dc, rc) = setup(&mut m, p);
    m.memory.write(p, b"glMultiTexCoord2fARB\0").unwrap();
    assert!(gl(&mut m, "wglGetProcAddress", &[p]) >= THUNK_BASE);
    m.memory.write(p, b"glNonexistent\0").unwrap();
    assert_eq!(gl(&mut m, "wglGetProcAddress", &[p]), 0);
    assert_eq!(gl(&mut m, "wglGetCurrentContext", &[]), rc);
    let args: Vec<u32> = [0f64, 2., 0., 2., -1., 1.]
        .into_iter()
        .flat_map(|v| [v.to_bits() as u32, (v.to_bits() >> 32) as u32])
        .collect();
    gl(&mut m, "glPushMatrix", &[]);
    gl(&mut m, "glOrtho", &args);
    gl(&mut m, "glGetFloatv", &[0xba6, p]);
    assert_eq!(m.memory.read_u32(p + 48).unwrap(), (-1f32).to_bits());
    gl(&mut m, "glPopMatrix", &[]);
    gl(&mut m, "glPopMatrix", &[]);
    assert_eq!(gl(&mut m, "glGetError", &[]), 0x504);
    assert_eq!(gl(&mut m, "glGetError", &[]), 0);
    assert_eq!(api(&mut m, "gdi32.dll", "SwapBuffers", &[dc]), 1);
    assert_eq!(m.frame_count(), 1);
    assert_eq!(m.take_gpu().last(), Some(&3));
    assert_eq!(gl(&mut m, "wglMakeCurrent", &[0, 0]), 1);
    assert_eq!(gl(&mut m, "wglGetCurrentDC", &[]), 0);
    assert_eq!(gl(&mut m, "wglDeleteContext", &[rc]), 1);
    assert_eq!(gl(&mut m, "wglMakeCurrent", &[dc, rc]), 0);
}
#[test]
fn checked_indexed_arrays_do_not_emit_partial_draws() {
    let mut m = machine();
    let p = 0x16000;
    setup(&mut m, p);
    m.take_gpu();
    for i in 0..3 {
        m.memory
            .write_u32(p + 12 * i, (i as f32).to_bits())
            .unwrap();
        m.memory.write_u32(p + 12 * i + 4, 0).unwrap();
        m.memory.write(p + 12 * i + 8, &[255, 0, 0, 255]).unwrap();
    }
    m.memory.write(p + 64, &[2, 0, 1, 0, 0, 0]).unwrap();
    gl(&mut m, "glEnableClientState", &[0x8074]);
    gl(&mut m, "glEnableClientState", &[0x8076]);
    gl(&mut m, "glVertexPointer", &[2, 0x1406, 12, p]);
    gl(&mut m, "glColorPointer", &[4, 0x1401, 12, p + 8]);
    gl(&mut m, "glDrawElements", &[4, 3, 0x1403, p + 64]);
    let cmd = m.take_gpu();
    assert_eq!(&cmd[26..29], &[7, 4, 3]);
    assert_eq!(cmd[67], 2f32.to_bits());
    assert_eq!(cmd[69], 0.5f32.to_bits());
    assert_eq!(cmd[71], 0xffff0000);
    m.memory.write_u32(p + 64, 0).unwrap();
    m.memory.write_u32(p + 68, u32::MAX).unwrap();
    gl(&mut m, "glDrawElements", &[4, 2, 0x1405, p + 64]);
    assert_eq!(gl(&mut m, "glGetError", &[]), 0x502);
    assert!(m.take_gpu().is_empty());
    gl(
        &mut m,
        "glTexImage2D",
        &[0xde1, 0, 3, 4, 4, 0, 0x1907, 0x1401, u32::MAX],
    );
    assert_eq!(gl(&mut m, "glGetError", &[]), 0x502);
    assert!(m.take_gpu().is_empty());
}

#[test]
fn gl_readback_checks_bounds_pack_and_forwarding() {
    let mut m = machine();
    let p = 0x16000;
    setup(&mut m, p);
    gl(&mut m, "glPixelStorei", &[0xd02, 2]); // PACK_ROW_LENGTH
    gl(&mut m, "glClear", &[0x4000]);
    m.set_gpu_reader(|commands, id, area| {
        assert!(commands.contains(&2));
        assert_eq!((id, area), (0, [3, 4, 1, 2]));
        Some(vec![1, 2, 3, 4, 5, 6, 7, 8])
    });
    gl(
        &mut m,
        "glReadPixels",
        &[3, 4, 1, 2, 0x80e0, 0x1401, u32::MAX],
    );
    assert_eq!(gl(&mut m, "glGetError", &[]), 0x502);
    m.memory.write(p, &[42; 12]).unwrap();
    gl(&mut m, "glReadPixels", &[3, 4, 1, 2, 0x80e0, 0x1401, p]);
    assert_eq!(gl(&mut m, "glGetError", &[]), 0);
    assert_eq!(
        m.memory.bytes(p, 12).unwrap(),
        &[3, 2, 1, 42, 42, 42, 42, 42, 7, 6, 5, 42]
    );
    assert!(m.take_gpu().is_empty());
    m.set_gpu_reader(|_, _, _| Some(vec![1, 2, 3, 4]));
    gl(
        &mut m,
        "glCopyTexImage2D",
        &[0xde1, 0, 0x1908, 0, 0, 1, 1, 0],
    );
    let image = m.take_gpu();
    assert_eq!(image[0], 16);
    assert_eq!(&image[2..], &[0, 0, 1, 1, 0x04030201]);
    gl(&mut m, "glCopyTexSubImage2D", &[0xde1, 0, 0, 0, 0, 0, 1, 1]);
    let sub = m.take_gpu();
    assert_eq!(&sub, &[15, image[1], 0, 0, 0, 1, 1, 0x04030201]);
    gl(&mut m, "glReadPixels", &[0, 0, 2, 2, 0x1908, 0x1401, p]); // short host reply
    assert_eq!(gl(&mut m, "glGetError", &[]), 0x502);
}

#[test]
fn lists_snapshot_client_data_use_live_transforms_and_bound_recursion() {
    let mut m = machine();
    let p = 0x16000;
    setup(&mut m, p);
    m.take_gpu();
    let id = gl(&mut m, "glGenLists", &[3]);
    assert_ne!(id, 0);
    assert_eq!(gl(&mut m, "glIsList", &[id]), 0);
    gl(&mut m, "glNewList", &[id, 0x1300]);
    m.memory.write(p, &[7, 11, 16, 255]).unwrap();
    gl(
        &mut m,
        "glTexImage2D",
        &[0xde1, 0, 4, 1, 1, 0, 0x1908, 0x1401, p],
    );
    gl(&mut m, "glColor4ubv", &[p]);
    gl(&mut m, "glEnableClientState", &[0x8074]);
    gl(&mut m, "glVertexPointer", &[2, 0x1406, 0, p + 32]);
    for (i, x) in [0.25f32, 0., 0., 0.25, 0., 0.].iter().enumerate() {
        m.memory
            .write_u32(p + 32 + i as u32 * 4, x.to_bits())
            .unwrap();
    }
    gl(&mut m, "glDrawArrays", &[4, 0, 3]);
    gl(&mut m, "glEndList", &[]);
    assert_eq!(gl(&mut m, "glGetError", &[]), 0);
    assert_eq!(gl(&mut m, "glIsList", &[id]), 1);
    m.memory.bytes_mut(p, 64).unwrap().fill(0);
    gl(&mut m, "glDisableClientState", &[0x8074]);
    gl(&mut m, "glTranslatef", &[0.5f32.to_bits(), 0, 0]);
    assert!(m.take_gpu().is_empty());
    gl(&mut m, "glNewList", &[id + 1, 0x1301]);
    gl(&mut m, "glListBase", &[id]);
    gl(&mut m, "glCallLists", &[1, 0x1401, p]);
    gl(&mut m, "glEndList", &[]);
    let cmd = m.take_gpu();
    assert_eq!(cmd[0], 16);
    assert_eq!(cmd[6], 0xff100b07);
    assert_eq!(cmd[7 + 67], 0.75f32.to_bits());
    assert_eq!(cmd[7 + 71], 0xff070b10);
    m.memory.write_u8(p, 1).unwrap();
    gl(&mut m, "glCallList", &[id + 1]);
    assert_eq!(m.take_gpu(), cmd);
    gl(&mut m, "glNewList", &[id + 2, 0x1300]);
    gl(&mut m, "glCallList", &[id + 2]);
    gl(&mut m, "glEndList", &[]);
    gl(&mut m, "glCallList", &[id + 2]);
    assert_eq!(gl(&mut m, "glGetError", &[]), 0x503);
    gl(&mut m, "glDeleteLists", &[id, 3]);
    assert_eq!(gl(&mut m, "glIsList", &[id + 1]), 0);
}

#[test]
fn lighting_uses_normal_matrix_and_flat_strip_provoking_colors() {
    let mut m = machine();
    let p = 0x16000;
    setup(&mut m, p);
    m.take_gpu();
    let one = 1f32.to_bits();
    gl(&mut m, "glEnable", &[0xb50]);
    gl(&mut m, "glEnable", &[0x4000]);
    gl(&mut m, "glScalef", &[one, one, 2f32.to_bits()]);
    gl(&mut m, "glBegin", &[0]);
    gl(&mut m, "glVertex2f", &[0, 0]);
    gl(&mut m, "glNormal3f", &[0, 0, (-1f32).to_bits()]);
    gl(&mut m, "glVertex2f", &[0, 0]);
    gl(&mut m, "glEnd", &[]);
    let cmd = m.take_gpu();
    // Ambient 0.04 plus diffuse 0.8 scaled by the inverse transpose.
    assert_eq!(cmd[71], 0xff707070);
    assert_eq!(cmd[80], 0xff0a0a0a);
    gl(&mut m, "glDisable", &[0xb50]);
    gl(&mut m, "glShadeModel", &[0x1d00]);
    gl(&mut m, "glBegin", &[5]);
    for i in 1..=4 {
        gl(&mut m, "glColor3ub", &[i, 0, 0]);
        gl(&mut m, "glVertex2f", &[0, 0]);
    }
    gl(&mut m, "glEnd", &[]);
    let cmd = m.take_gpu();
    assert_eq!(&cmd[26..29], &[7, 4, 6]);
    for i in 0..6 {
        assert_eq!(cmd[71 + i * 9], if i < 3 { 0xff030000 } else { 0xff040000 });
    }
    assert_eq!(gl(&mut m, "glGetError", &[]), 0);
}
