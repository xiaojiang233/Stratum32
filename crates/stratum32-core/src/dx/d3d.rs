use super::*;
use crate::display::Mode;

pub(super) fn display_format(bits: u32) -> u32 {
    match bits {
        16 => 23, // D3DFMT_R5G6B5
        _ => 22,  // D3DFMT_X8R8G8B8
    }
}

type Reader = dyn Fn(&[u32], u32, [u32; 4]) -> Option<Vec<u8>>;
#[derive(Default)]
pub(crate) struct Render {
    reader: Option<Box<Reader>>,
    pub(super) resources: BTreeMap<u32, resources::Resource>,
    pub(super) image_locks: BTreeMap<(u32, u32), u32>,
    pub(super) back: u32,
    pub(super) format: u32,
    pub frames: u64,
    pub(super) last_present_us: u64,
    pub commands: Vec<u32>,
    last_gpu: Vec<u32>,
    pub(super) batch: Option<(usize, usize)>,
    pub enabled: bool,
    root: u32,
    pub(super) device: u32,
    pub width: u32,
    pub height: u32,
    states: BTreeMap<u32, u32>,
    stages: BTreeMap<(u32, u32), u32>,
    matrices: BTreeMap<u32, [f32; 16]>,
    pub(super) viewport: [u32; 6],
    pub(super) fvf: u32,
    pub(super) declarations: BTreeMap<u32, declaration::Declaration>,
    pub(super) declaration: u32,
    pub(super) streams: [Stream; 16],
    pub(super) creation: [u32; 4],
    pub(super) api9: bool,
    pub(super) shaders: shader::Shaders,
    pub(super) samples: u32,
    pub(super) indices: (u32, u32),
    pub(super) textures: [u32; 20],
    pub(super) render_target: u32,
    pub(super) extra_targets: [u32; 3],
    pub(super) depth_stencil: u32,
    auto_depth_format: u32,
    scene: bool,
    pub fullscreen: bool,
}
#[derive(Default, Clone, Copy)]
pub(super) struct Stream {
    pub id: u32,
    pub offset: u32,
    pub stride: u32,
}
impl Render {
    pub(super) fn can_sync(&self) -> bool {
        self.enabled && self.reader.is_some()
    }

    // Readback is a synchronization point. Submit earlier draws before
    // returning pixels to the guest, even if it hasn't presented yet.
    pub(super) fn read_pixels(&mut self, id: u32, area: [u32; 4]) -> Option<Vec<u8>> {
        let read = self.reader.as_ref()?;
        let [_, _, w, h] = area;
        if !self.enabled || w > 4096 || h > 4096 {
            return None;
        }
        self.batch = None;
        let data = read(&self.commands, id, area);
        self.commands.clear();
        data.filter(|p| p.len() == (w * h * 4) as usize)
    }
    fn bound_resources(&self) -> Vec<u32> {
        if self.api9 {
            let mut held = vec![
                self.indices.0,
                self.render_target,
                self.depth_stencil,
                self.shaders.bound[0],
                self.shaders.bound[1],
                self.declaration,
            ];
            held.extend(self.streams.map(|s| s.id));
            held.extend(self.textures);
            held.extend(self.extra_targets);
            held
        } else {
            Vec::new()
        }
    }
}
impl Machine {
    pub(super) fn drop_device(&mut self, handle: u32) -> Result<()> {
        let r = &mut self.dx.render;
        if r.device != handle {
            return Ok(());
        }
        r.device = 0;
        let root = r.api9.then_some(r.root);
        let held = r.bound_resources();
        r.shaders.reset(&mut r.commands, r.enabled);
        r.declaration = 0;
        r.api9 = false;
        r.root = 0;
        r.render_target = 0;
        r.extra_targets = [0; 3];
        r.depth_stencil = 0;
        r.auto_depth_format = 0;
        r.textures = [0; 20];
        r.streams = Default::default();
        r.indices = (0, 0);
        r.width = 0;
        r.height = 0;
        let fullscreen = std::mem::take(&mut r.fullscreen);
        let old = std::mem::take(&mut r.back);
        if old != 0 {
            self.release(old)?;
        }
        for h in held.into_iter().chain(root).filter(|&v| v != 0) {
            self.release(h)?;
        }
        if fullscreen {
            self.change_mode(self.display.saved)?;
        }
        Ok(())
    }

    pub(crate) fn resize_fullscreen_device(&mut self, mode: Mode) -> Result<()> {
        let Mode { w, h, bpp } = mode;
        let r = &self.dx.render;
        let depth_changed = self.display.current.bpp != bpp;
        if r.fullscreen && ((r.width, r.height) != (w, h) || depth_changed) {
            let auto = r.auto_depth_format;
            let samples = r.samples;
            let held = [
                r.render_target,
                r.depth_stencil,
                r.extra_targets[0],
                r.extra_targets[1],
                r.extra_targets[2],
            ];
            let depth = if auto == 0 {
                0
            } else {
                self.auto_depth_stencil(w, h, auto, samples)?
                    .ok_or("out of depth surface memory")?
            };
            if self.dx.render.api9 {
                for id in held.into_iter().filter(|&v| v != 0) {
                    self.release(id)?;
                }
            }
            self.replace_backbuffer(w, h)?;
            self.dx.render.depth_stencil = depth;
            if depth_changed {
                self.dx.render.format = display_format(bpp);
            }
            if let Some(window) = &self.gui.window {
                self.gui.post(
                    [window.hwnd, 5, 0, w | (h << 16)],
                    (self.clock_us / 1000) as u32,
                );
            }
        }
        Ok(())
    }

    fn replace_backbuffer(&mut self, w: u32, h: u32) -> Result<()> {
        // Release just the device's reference. A guest holding the old
        // surface must retain its original allocation and pitch until Release.
        let old = std::mem::take(&mut self.dx.render.back);
        if old != 0 {
            self.release(old)?;
        }
        let r = &mut self.dx.render;
        r.batch = None;
        r.width = w;
        r.height = h;
        r.viewport = [0, 0, w, h, 0, 1f32.to_bits()];
        r.render_target = 0;
        r.extra_targets = [0; 3];
        r.depth_stencil = 0;
        if r.enabled {
            r.commands.extend([1, w, h]);
            if r.samples != 0 {
                r.commands.extend([9, r.samples]);
            }
        }
        Ok(())
    }

    pub fn set_gpu_reader(
        &mut self,
        reader: impl Fn(&[u32], u32, [u32; 4]) -> Option<Vec<u8>> + 'static,
    ) {
        self.dx.render.reader = Some(Box::new(reader));
    }
    pub fn enable_gpu(&mut self) {
        self.dx.render.enabled = true;
    }
    pub fn take_gpu(&mut self) -> Vec<u32> {
        self.dx.render.batch = None;
        std::mem::take(&mut self.dx.render.commands)
    }
    pub fn take_gpu_slice(&mut self) -> &[u32] {
        self.dx.render.batch = None;
        self.dx.render.last_gpu.clear();
        std::mem::swap(&mut self.dx.render.last_gpu, &mut self.dx.render.commands);
        &self.dx.render.last_gpu
    }
}
pub(super) fn words(m: &mut Machine, p: u32, x: &[u32]) -> Result<()> {
    let out = m.memory.bytes_mut(p, x.len() * 4)?;
    for (src, dst) in x.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
        dst.copy_from_slice(&src.to_le_bytes());
    }
    Ok(())
}
fn caps(m: &mut Machine, p: u32) -> Result<()> {
    let mut c = [0u32; 53];
    c[0] = 1;
    c[3] = 0x20000000;
    c[5] = 0x80000001;
    c[7] = 0x19000;
    c[8] = 0x7f;
    c[9] = 0x10111;
    c[10] = 255;
    c[11] = 0x7ff;
    c[12] = 0x7ff;
    c[13] = 255;
    c[14] = 0x84208;
    c[15] = 5;
    c[16] = 0x30300 | 3;
    c[19] = 7;
    c[22] = 4096;
    c[23] = 4096;
    c[25] = 4096;
    c[26] = 4096;
    c[27] = 1;
    c[28] = 1f32.to_bits();
    c[35] = 8;
    c[36] = 0x3ff;
    c[37] = 2;
    c[38] = 2;
    c[40] = 8;
    c[41] = 6;
    c[42] = 1;
    c[44] = 1f32.to_bits();
    c[45] = 65535;
    c[46] = 65535;
    c[47] = 1;
    c[48] = 256;
    words(m, p, &c)
}
fn reset(m: &mut Machine, p: u32, nine: bool) -> Result<bool> {
    let extra = if nine { 4 } else { 0 };
    m.memory.bytes(p, 52 + extra as usize)?;
    let samples = if nine { m.memory.read_u32(p + 16)? } else { 0 };
    if nine
        && (!matches!(samples, 0 | 4)
            || (samples != 0
                && (m.memory.read_u32(p + 24)? != 1
                    || m.memory.read_u32(p + 36)? != 0 && m.memory.read_u32(p + 40)? != 80))
            || m.memory.read_u32(p + 20)? != 0
            || m.memory.read_u32(p + 12)? > 1
            || !matches!(m.memory.read_u32(p + 8)?, 0 | 21..=26))
    {
        return Ok(false);
    }
    let w = m.memory.read_u32(p)?;
    let h = m.memory.read_u32(p + 4)?;
    let windowed = m.memory.read_u32(p + 28 + extra)? != 0;
    let desktop = m.display.current;
    let client = m
        .gui
        .window
        .as_ref()
        .map(|win| (win.bounds.w() as u32, win.bounds.h() as u32));
    let (cw, ch) = if windowed {
        client.unwrap_or((desktop.w, desktop.h))
    } else if !m.display.fixed && desktop == m.display.saved {
        // Legacy compact mode has a VGA fallback when no HWND exists.
        client.unwrap_or((640, 480))
    } else {
        (desktop.w, desktop.h)
    };
    let w = if w == 0 { cw } else { w };
    let h = if h == 0 { ch } else { h };
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) || w * h > 8_388_608 {
        return Ok(false);
    }
    let format = match m.memory.read_u32(p + 8)? {
        0 => display_format(desktop.bpp),
        f => f,
    };
    m.memory.bytes_mut(p, if nine { 16 } else { 12 })?;
    // EnableAutoDepthStencil requests a real device-owned surface. An
    // application can immediately GetDepthStencilSurface and retain it.
    let auto = if nine && m.memory.read_u32(p + 36)? != 0 {
        m.memory.read_u32(p + 40)?
    } else {
        0
    };
    let depth = if auto != 0 {
        if !matches!(auto, 70 | 71 | 73 | 75 | 77 | 79 | 80) {
            return Ok(false);
        }
        let Some(id) = m.auto_depth_stencil(w, h, auto, samples)? else {
            return Ok(false);
        };
        id
    } else {
        0
    };
    let was_fullscreen = std::mem::take(&mut m.dx.render.fullscreen);
    let mode_change = if !windowed {
        let bpp = if matches!(format, 23..=26) { 16 } else { 32 };
        m.change_mode(Mode { w, h, bpp })
    } else if was_fullscreen {
        m.change_mode(m.display.saved)
    } else {
        Ok(())
    };
    if mode_change.is_err() {
        m.dx.render.fullscreen = was_fullscreen;
        if depth != 0 {
            m.release(depth)?;
        }
        return Ok(false);
    }
    let held = m.dx.render.bound_resources();
    for h in held.into_iter().filter(|&h| h != 0) {
        m.release(h)?;
    }
    words(m, p, &[w, h, format])?;
    if nine {
        m.memory.write_u32(p + 12, 1)?;
    }
    m.dx.render.samples = samples;
    m.replace_backbuffer(w, h)?;
    let r = &mut m.dx.render;
    r.shaders.reset(&mut r.commands, r.enabled);
    r.declaration = 0;
    r.api9 = nine;
    r.auto_depth_format = auto;
    r.depth_stencil = depth;
    r.fvf = 0;
    r.streams = Default::default();
    r.indices = (0, 0);
    r.scene = false;
    r.format = format;
    r.fullscreen = !windowed;
    r.states.clear();
    r.stages.clear();
    r.matrices.clear();
    r.textures = [0; 20];
    r.states.extend([
        (14, 1),
        (19, 2),
        (20, 1),
        (22, 3), // D3DRS_CULLMODE defaults to D3DCULL_CCW.
        (23, 4),
        (25, 8),
        (60, u32::MAX),
        (137, 1),
        (168, 15),
        (171, 1),
    ]);
    r.stages.extend([
        ((0, 1), 4),
        ((0, 2), 2),
        ((0, 3), 1),
        ((0, 4), 2),
        ((0, 5), 2),
        ((0, 6), 1),
    ]);
    if m.trace {
        m.output.push(crate::Output::Trace(format!(
            "backbuffer {w}x{h} fmt={} windowed={}",
            m.memory.read_u32(p + 8)?,
            m.memory.read_u32(p + 28 + extra)?
        )))
    }
    Ok(true)
}
pub(super) fn invoke(m: &mut Machine, kind: Interface, n: &str, a: &[u32]) -> Result<u32> {
    let nine = kind.dll() == "d3d9.dll";
    let kind = match kind {
        Device9 => Device,
        D3d9 => D3d,
        Texture9 => Texture,
        Surface9 => Surface,
        Vertices9 => Vertices,
        Indices9 => Indices,
        k => k,
    };
    let h = a[0];
    let r = &mut m.dx.render;
    match (kind, n) {
        (Device, "Clear") => {
            if a[1] != 0 {
                return Err("partial clear not yet supported".into());
            }
            if r.enabled {
                r.commands.extend([2, a[3], a[4], a[5]]);
                r.commands.extend(&r.viewport[..4]);
            }
        }
        (Device, "Present") => {
            if r.enabled {
                r.commands.push(3);
            }
            r.frames += 1;
            m.clock_us = m.clock_us.max(r.last_present_us + 16667);
            r.last_present_us = m.clock_us;
            m.state = crate::State::Yield(crate::Yield::Poll);
        }
        (D3d, "GetAdapterCount") => return Ok(1),
        (D3d, "GetAdapterModeCount") => {
            return Ok(if a[1] == 0 {
                m.display.modes().count() as u32
            } else {
                0
            })
        }
        (D3d, "GetAdapterIdentifier") => {
            let p = a[3];
            m.memory.bytes_mut(p, 1068)?.fill(0);
            m.memory.write(p, b"stratum32")?;
            m.memory.write(p + 512, b"Stratum32 WebGL2")?;
        }
        (D3d, "GetAdapterDisplayMode") | (Device, "GetDisplayMode") | (D3d, "EnumAdapterModes") => {
            let p = *a.last().unwrap();
            if (kind == D3d && a[1] != 0) || p == 0 {
                return Ok(INVALID);
            }
            let mode = if n == "EnumAdapterModes" {
                let Some(mode) = m.display.modes().nth(a[2] as usize) else {
                    return Ok(INVALID);
                };
                mode
            } else {
                m.display.current
            };
            words(m, p, &[mode.w, mode.h, 60, display_format(mode.bpp)])?
        }
        (
            D3d,
            "CheckDeviceType"
            | "CheckDeviceFormat"
            | "CheckDepthStencilMatch"
            | "CheckDeviceMultiSampleType",
        ) => {
            if a[1] != 0 || n == "CheckDeviceMultiSampleType" && a[5] != 0 {
                return Ok(0x8876086a);
            }
        }
        (_, "GetDeviceCaps") => caps(m, *a.last().unwrap())?,
        (D3d, "CreateDevice") => {
            if a[1] != 0
                || a[6] == 0
                || a[5] == 0
                || ((nine || r.api9) && r.device != 0)
                || !reset(m, a[5], nine)?
            {
                return Ok(INVALID);
            }
            m.dx.render.root = h;
            if nine {
                m.retain(h)?;
                m.dx.render.creation.copy_from_slice(&a[1..5]);
            }
            let interface = if !nine {
                Device
            } else if m.dx.objects[&h].kind == D3d9Ex {
                Device9Ex
            } else {
                Device9
            };
            m.dx.render.device = m.give(interface, a[6])?;
            if let Some(window) = m.gui.window.as_mut() {
                let hwnd = window.hwnd;
                window.visible = true;
                let now = (m.clock_us / 1000) as u32;
                // Exclusive device activation also shows the focus window.
                for (msg, wp, lp) in [
                    (0x1c, 1, 0),
                    (6, 1, 0),
                    (7, 0, 0),
                    (5, 0, m.dx.render.width | (m.dx.render.height << 16)),
                ] {
                    m.gui.post([hwnd, msg, wp, lp], now);
                }
            }
        }
        (Device, "Reset") => {
            if a[1] == 0 || !reset(m, a[1], nine)? {
                return Ok(INVALID);
            }
        }
        (Device, "GetAvailableTextureMem") => return Ok(64 << 20),
        (Device, "TestCooperativeLevel") => {}
        (Device, "ResourceManagerDiscardBytes") => {
            // Managed images stay in guest memory. Evict only resident GPU copies.
            for (&id, v) in &mut r.resources {
                if v.pool == 1 && v.owner == 0 && !v.dirty {
                    v.dirty = true;
                    if r.enabled {
                        r.commands.extend([5, id]);
                    }
                }
            }
        }
        (Device, "GetDirect3D") | (_, "GetDevice") => {
            let p = if n == "GetDevice" { r.device } else { r.root };
            m.retain(p)?;
            m.memory.write_u32(a[1], p)?;
        }
        (Device, "SetVertexShader") => r.fvf = a[1],
        (Device, "SetStreamSource") => {
            if a[1] != 0 {
                return Ok(INVALID);
            }
            r.streams[0] = Stream {
                id: a[2],
                offset: 0,
                stride: a[3],
            };
        }
        (Device, "SetIndices") => r.indices = (a[1], a[2]),
        (
            Device,
            "DrawPrimitive" | "DrawPrimitiveUP" | "DrawIndexedPrimitive" | "DrawIndexedPrimitiveUP",
        ) => return draw(m, n, a),
        (Device, "GetVertexShader") => m.memory.write_u32(a[1], r.fvf)?,
        (Device, "SetRenderState") if a[1] == 22 && !(1..=3).contains(&a[2]) => return Ok(INVALID),
        (Device, "SetRenderState") => {
            r.states.insert(a[1], a[2]);
        }
        (Device, "GetRenderState") => m
            .memory
            .write_u32(a[2], *r.states.get(&a[1]).unwrap_or(&0))?,
        (Device, "SetTextureStageState") => {
            if nine && a[1] < 8 && matches!(a[2], 7..=10 | 22 | 23) && r.enabled {
                r.batch = None;
                r.commands.extend([21, a[1], a[2], a[3]]);
            }
            r.stages.insert((a[1], a[2]), a[3]);
        }
        (Device, "GetTextureStageState") => m
            .memory
            .write_u32(a[3], *r.stages.get(&(a[1], a[2])).unwrap_or(&0))?,
        (Device, "SetTexture") => {
            let stage = a[1] as usize;
            if stage < 2 {
                r.textures[stage] = a[2];
            } else if a[2] != 0 {
                return Err(format!("unsupported texture stage {stage}"));
            }
        }
        (Device, "SetTransform") => {
            let mut mat = [0.; 16];
            for (i, v) in mat.iter_mut().enumerate() {
                *v = f32::from_bits(m.memory.read_u32(a[2] + i as u32 * 4)?);
            }
            r.matrices.insert(a[1], mat);
        }
        (Device, "GetTransform") => {
            let mat = r.matrices.get(&a[1]).copied().unwrap_or_else(identity);
            words(m, a[2], &mat.map(f32::to_bits))?;
        }
        (Device, "GetViewport") => {
            let v = r.viewport;
            words(m, a[1], &v)?;
        }
        (Device, "SetViewport") => {
            for (i, v) in r.viewport.iter_mut().enumerate() {
                *v = m.memory.read_u32(a[1] + i as u32 * 4)?;
            }
        }
        (Device, "BeginScene" | "EndScene") => {
            let begin = n == "BeginScene";
            if r.scene == begin {
                return Ok(INVALID);
            }
            r.scene = begin;
        }
        _ => return resources::invoke(m, kind, n, a),
    }
    Ok(0)
}
fn identity() -> [f32; 16] {
    std::array::from_fn(|i| if i % 5 == 0 { 1. } else { 0. })
}
impl Render {
    // Fixed-function texture coordinates are extended from (s,t) to (s,t,1).
    // XYZRHW vertices already contain the final coordinates.
    fn uv(&self, u: f32, v: f32, pre: bool) -> [f32; 2] {
        if !pre && self.stages.get(&(0, 24)) == Some(&2) {
            if let Some(t) = self.matrices.get(&16) {
                return [u * t[0] + v * t[4] + t[8], u * t[1] + v * t[5] + t[9]];
            }
        }
        [u, v]
    }
    // Combine adjacent quads with exactly the same GPU state. A clear, upload,
    // present, slice boundary or other command terminates the current batch.
    fn submit(&mut self, mut cmd: Vec<u32>) {
        if cmd[0] != 7 || cmd[1] != 5 || cmd[2] != 4 {
            self.batch = None;
            self.commands.extend(cmd);
            return;
        }
        let out = &mut self.commands;
        cmd[1] = 4;
        let start = if let Some((start, end)) = self.batch.filter(|&(_, end)| end == out.len()) {
            debug_assert_eq!(out.len(), end);
            if out[start + 3..start + 41] == cmd[3..41] {
                start
            } else {
                out.len()
            }
        } else {
            out.len()
        };
        if start == out.len() {
            out.extend(&cmd[..41]);
            out[start + 2] = 0;
        }
        for v in [0, 1, 2, 2, 1, 3] {
            out.extend(&cmd[41 + 9 * v..50 + 9 * v]);
        }
        out[start + 2] += 6;
        self.batch = Some((start, out.len()));
    }
    fn transform(&self, mut v: [f32; 4]) -> [f32; 4] {
        for state in [256, 2, 3] {
            if let Some(mat) = self.matrices.get(&state) {
                v = std::array::from_fn(|j| {
                    v[0] * mat[j] + v[1] * mat[4 + j] + v[2] * mat[8 + j] + v[3] * mat[12 + j]
                });
            }
        }
        v
    }
}
fn draw(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let r = &m.dx.render;
    let fvf = r.fvf;
    let decl = r.declarations.get(&r.declaration).map(|d| d.layout);
    let pre = if let Some(layout) = decl {
        layout.transformed
    } else {
        match fvf & 14 {
            2 => false,
            4 => true,
            _ if r.api9 => return Ok(INVALID),
            _ => return Err(format!("unsupported FVF {fvf:#x}")),
        }
    };
    let sampled = r.shaders.samplers() | if r.shaders.bound[1] == 0 { 3 } else { 0 };
    let mut implicit = r.shaders.legacy_pixel().then_some(0u32);
    if r.api9 {
        let dims = (r.shaders.dimensions(1) as u64) | ((r.shaders.dimensions(0) as u64) << 32);
        for (unit, &id) in r.textures.iter().enumerate() {
            if id == 0 || sampled & (1 << unit) == 0 {
                continue;
            }
            let dimension = match m.dx.objects.get(&id).map(|o| o.kind) {
                Some(Texture9) => 0,
                Some(CubeTexture9) => 1,
                Some(VolumeTexture9) => 2,
                _ => return Ok(INVALID),
            };
            if let Some(ref mut bits) = implicit {
                if unit < 16 {
                    *bits |= (dimension as u32) << (2 * unit);
                    continue;
                }
            }
            if ((dims >> (2 * unit)) & 3) != dimension {
                return Ok(INVALID);
            }
        }
    }
    // Avoid sampling an attachment in the same draw, which is undefined
    // in D3D and a WebGL feedback-loop error.
    if r.api9 {
        for target in std::iter::once(r.render_target)
            .chain(r.extra_targets)
            .filter(|&v| v != 0)
        {
            let owner = m.resource(target)?.owner;
            if owner != 0
                && r.textures
                    .iter()
                    .enumerate()
                    .any(|(unit, &id)| id == owner && sampled & (1 << unit) != 0)
            {
                return Ok(INVALID);
            }
        }
    }
    let programmable = r.shaders.bound[0] != 0;
    if programmable && pre {
        return Ok(INVALID);
    }
    let indexed = n.contains("Indexed");
    let up = n.ends_with("UP");
    let primitive = a[1];
    let prim_count = if indexed {
        if up {
            a[4]
        } else {
            a[5]
        }
    } else if up {
        a[2]
    } else {
        a[3]
    };
    if prim_count > 65536 {
        return Ok(INVALID);
    }
    let count = match primitive {
        4 => prim_count * 3,
        5 | 6 => prim_count + 2,
        1 => prim_count,
        2 => prim_count * 2,
        3 => prim_count + 1,
        _ if r.api9 => return Ok(INVALID),
        _ => return Err(format!("unsupported topology {primitive}")),
    };
    let stream = r.streams[0];
    let (addr, stride) = if up {
        (a[a.len() - 2], a[a.len() - 1])
    } else {
        let b = m.resource(stream.id)?;
        if stream.offset > b.size {
            return Ok(INVALID);
        }
        (b.data + stream.offset, stream.stride)
    };
    let tex = if sampled & 1 != 0 { r.textures[0] } else { 0 };
    let tex1 = if sampled & 2 != 0 { r.textures[1] } else { 0 };
    let (idx, idx_size, base) = if indexed {
        if up {
            (a[5], if a[6] == 101 { 2 } else { 4 }, 0)
        } else {
            let b = m.resource(r.indices.0)?;
            let size = if b.fmt == 101 { 2 } else { 4 };
            if a[4]
                .checked_add(count)
                .is_none_or(|end| end > b.size / size)
            {
                return Ok(INVALID);
            }
            (b.data + a[4] * size, size, r.indices.1)
        }
    } else {
        (0, 0, if up { 0 } else { a[2] })
    };
    if idx_size != 0 && idx.checked_add(idx_size * count).is_none() {
        return Ok(INVALID);
    }
    let mut limit = if up {
        None
    } else {
        Some((m.resource(stream.id)?.size - stream.offset) / stride.max(1))
    };
    let mut offset = if pre { 16 } else { 12 };
    if fvf & 0x10 != 0 {
        offset += 12
    }
    if fvf & 0x20 != 0 {
        offset += 4
    }
    let color = offset;
    if fvf & 0x40 != 0 {
        offset += 4
    }
    if fvf & 0x80 != 0 {
        offset += 4
    }
    let uv_count = (fvf >> 8) & 0xf;
    let layout = decl.unwrap_or(declaration::Layout {
        position: 0,
        transformed: pre,
        float4: pre,
        color: (fvf & 0x40 != 0).then_some(color),
        uv: [
            (uv_count >= 1).then_some(offset),
            (uv_count >= 2).then_some(offset + 8),
        ],
        size: offset + uv_count * 8,
    });
    if stride < layout.size || stride > 4096 {
        if r.api9 {
            return Ok(INVALID);
        }
        return Err(format!("invalid stride {stride} FVF {fvf:#x}"));
    }
    let plan = if let Some(inputs) = r.shaders.inputs() {
        let Some(plan) =
            declaration::fetch_plan(r.declarations.get(&r.declaration), fvf, layout, inputs)
        else {
            return Ok(INVALID);
        };
        plan
    } else {
        Vec::new()
    };
    // Validate each participating stream before the first fetch. Limit
    // indices by the shortest buffer, including per-stream byte offsets.
    let mut streams = [(0, 0, 0); 16];
    if let Some(decl) = r.declarations.get(&r.declaration) {
        for (unit, &size) in decl.sizes.iter().enumerate().skip(1) {
            if size == 0 {
                continue;
            }
            let s = r.streams[unit];
            if up || !programmable || s.id == 0 || s.stride < size {
                return Ok(INVALID);
            }
            let b = m.resource(s.id)?;
            if s.offset > b.size || b.size - s.offset < size {
                return Ok(INVALID);
            }
            let count = (b.size - s.offset - size) / s.stride + 1;
            limit = Some(limit.map_or(count, |v| v.min(count)));
            streams[unit] = (b.data + s.offset, s.stride, size);
        }
    }
    // Units 0 and 1 travel in the legacy header. Remaining PS units and
    // vertex samplers are only uploaded when referenced by a shader.
    let extra: Vec<_> = r
        .textures
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(unit, _)| sampled & (1 << unit) != 0)
        .map(|(unit, &id)| (unit as u32, id))
        .collect();
    for &(_, id) in &extra {
        m.upload(id)?;
    }
    m.upload(tex)?;
    m.upload(tex1)?;
    let r = &m.dx.render;
    let words = if programmable { plan.len() * 4 } else { 9 };
    let mut cmd = Vec::with_capacity(41 + count as usize * words);
    cmd.extend([
        if programmable { 17 } else { 7 },
        primitive | (plan.len() as u32) << 8,
        count,
        tex,
    ]);
    cmd.extend(&r.viewport);
    // Wire format is decoded by web/src/directx.ts.
    // Pack ZENABLE and CULLMODE into separate bytes of the raster word.
    // Keep culling in the batch key even when just the winding changes.
    let depth = r.states.get(&7).copied().unwrap_or(0) & 0xff;
    let cull = r.states.get(&22).copied().unwrap_or(3);
    cmd.push(depth | (cull << 8));
    for k in [14, 23, 27, 19, 20, 15, 24, 25, 60, 28, 34, 36, 37] {
        cmd.push(*r.states.get(&k).unwrap_or(&0));
    }
    for k in [1, 2, 3, 4, 5, 6] {
        cmd.push(*r.stages.get(&(0, k)).unwrap_or(&0));
    }
    // Preserve the 41-word header. For D3D9 each sampler occupies a
    // half-word; the high byte of its min filter carries the mip filter.
    for k in [13, 14, 16, 17] {
        let state = |unit, key| r.stages.get(&(unit, key)).copied().unwrap_or(0);
        let param = |unit| {
            (state(unit, k) & 255)
                | if k == 13 {
                    (state(unit, 15) & 255) << 8
                } else if k == 17 {
                    (state(unit, 18) & 255) << 8
                } else {
                    0
                }
        };
        cmd.push(if r.api9 {
            param(0) | (param(1) << 16)
        } else {
            state(0, k)
        });
    }
    cmd.push(tex1);
    for k in [1, 2, 3, 4, 5, 6] {
        cmd.push(*r.stages.get(&(1, k)).unwrap_or(&0));
    }
    let [vx, vy, vw, vh, _, _] = r.viewport;
    for j in 0..count {
        let relative = match idx_size {
            2 => m.memory.read_u16(idx + 2 * j)? as u32,
            4 => m.memory.read_u32(idx + j * 4)?,
            _ => j,
        };
        let index = if r.api9 && indexed && !up {
            relative.checked_add_signed(base as i32)
        } else {
            relative.checked_add(base)
        };
        let Some(index) = index else {
            return Ok(INVALID);
        };
        if limit.is_some_and(|n| index >= n) {
            return Ok(INVALID);
        }
        let v = addr
            .checked_add(index.checked_mul(stride).ok_or("vertex overflow")?)
            .ok_or("vertex overflow")?;
        let src = m.memory.bytes(v, stride as usize)?;
        if programmable {
            for element in &plan {
                let bytes = if element.stream == 0 {
                    src
                } else {
                    let (base, step, len) = streams[element.stream];
                    m.memory.bytes(base + step * index, len as usize)?
                };
                cmd.extend(element.read(bytes));
            }
            continue;
        }
        let word = |o: u32| u32::from_le_bytes(src[o as usize..o as usize + 4].try_into().unwrap());
        let f = |o| f32::from_bits(word(o));
        let pos = |n| f(layout.position + n);
        let clip = if pre {
            let w = if pos(12) == 0. { 1. } else { 1. / pos(12) };
            [
                ((pos(0) + 0.5 - vx as f32) * 2. / vw as f32 - 1.) * w,
                (1. - (pos(4) + 0.5 - vy as f32) * 2. / vh as f32) * w,
                pos(8) * w,
                w,
            ]
        } else {
            let position = [
                pos(0),
                pos(4),
                pos(8),
                if layout.float4 { pos(12) } else { 1. },
            ];
            r.transform(position)
        };
        cmd.extend(clip.map(f32::to_bits));
        cmd.push(layout.color.map(word).unwrap_or(0xffffffff));
        let uv0 = match layout.uv[0] {
            Some(o) => r.uv(f(o), f(o + 4), pre),
            None => [0., 0.],
        };
        let uv1 = layout.uv[1].map(|o| [f(o), f(o + 4)]).unwrap_or(uv0);
        cmd.extend(uv0.map(f32::to_bits));
        cmd.extend(uv1.map(f32::to_bits));
    }
    let r = &mut m.dx.render;
    if r.enabled {
        if let Some(bits) = implicit {
            r.batch = None;
            r.commands.extend([22, bits]);
        }
        for (unit, id) in extra {
            let state = |k| r.stages.get(&(unit, k)).copied().unwrap_or(0) & 255;
            r.commands.extend([
                18,
                unit,
                id,
                state(13) | (state(15) << 8),
                state(14),
                state(16),
                state(17) | (state(18) << 8),
            ]);
        }
        r.submit(cmd);
    }
    // D3D9 must release the old binding before clearing the handle.
    if up && !r.api9 {
        r.streams[0] = Stream::default()
    }
    Ok(0)
}

#[test]
fn automatic_depth_is_a_retained_surface_and_reset_replaces_only_device_reference() {
    let mut m = Machine::load(
        include_bytes!("../../../../web/public/hello.exe"),
        crate::Config {
            memory_size: 16 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    let p = 0x16000;
    words(&mut m, p, &[320, 240, 22, 1, 0, 0, 1, 0, 1, 1, 80, 0, 0, 0]).unwrap();
    assert!(reset(&mut m, p, true).unwrap());
    let depth = m.dx.render.depth_stencil;
    assert_ne!(depth, 0);
    assert_eq!(
        resources::invoke(&mut m, Device9, "GetDepthStencilSurface", &[0, p + 64]).unwrap(),
        0
    );
    assert_eq!(m.memory.read_u32(p + 64).unwrap(), depth);
    let surface = m.resource(depth).unwrap();
    assert_eq!(
        (surface.w, surface.h, surface.fmt, surface.usage),
        (320, 240, 80, 2)
    );
    m.memory.write_u32(p, 640).unwrap();
    assert!(reset(&mut m, p, true).unwrap());
    let next = m.dx.render.depth_stencil;
    assert_ne!(depth, next);
    assert_eq!(m.resource(next).unwrap().w, 640);
    assert_eq!(m.resource(depth).unwrap().w, 320);
    assert_eq!(m.release(depth).unwrap(), 0);
    m.memory.write_u32(p + 36, 0).unwrap();
    assert!(reset(&mut m, p, true).unwrap());
    assert_eq!(m.dx.render.depth_stencil, 0);
    assert!(m.resource(next).is_err());
}
