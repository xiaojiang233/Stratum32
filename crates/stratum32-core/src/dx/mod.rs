mod abi;
mod d3d;
mod d3d9;
mod ddraw;
mod declaration;
mod ex;
pub(crate) mod gl;
mod resources;
mod shader;
mod sound;
use crate::{Machine, Result};
use abi::Interface::{self, *};
use std::collections::BTreeMap;
const NO_INTERFACE: u32 = 0x80004002;
const INVALID: u32 = 0x8876086c;
const SYS_MOUSE: [u8; 16] = 0x601b1d6fa0d5cf11bfc7444553540000u128.to_be_bytes();
const SYS_KEYBOARD: [u8; 16] = 0x612b1d6fa0d5cf11bfc7444553540000u128.to_be_bytes();
pub(super) const IID_NOTIFY: [u8; 16] = 0x830721b0cd89d011af0800a0c925cd16u128.to_be_bytes();
impl Interface {
    fn supports(self, id: &[u8]) -> bool {
        if id == [0, 0, 0, 0, 0, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 70] {
            return true;
        }
        if matches!(
            self,
            Texture9 | CubeTexture9 | VolumeTexture9 | Vertices9 | Indices9 | Surface9
        ) && id == 0x5dc0ee057d8f6243b999d1baf357c704u128.to_be_bytes()
        {
            return true; // IDirect3DResource9
        }
        if matches!(self, Texture9 | CubeTexture9 | VolumeTexture9)
            && id == 0x7ea80c583c1d544d991db7d3e3c298ceu128.to_be_bytes()
        {
            return true; // IDirect3DBaseTexture9
        }
        match self {
            Query9 => id == 0x601477d995a6264fbbd327b840b541ccu128.to_be_bytes(),
            Declaration9 => id == 0x9cc513ddfa369840a8fbc7ed39dc8546u128.to_be_bytes(),
            VertexShader9 => id == 0x7e55c5ef656213468a9443857889eb36u128.to_be_bytes(),
            PixelShader9 => id == 0xdcdb3b6d025b1544b852ce5e8bccb289u128.to_be_bytes(),
            D3d9Ex => {
                D3d9.supports(id) || id == 0x41721702fc690c408ff193a44df6861du128.to_be_bytes()
            }
            Device9Ex => {
                Device9.supports(id) || id == 0xce108bb149265a40870f95f777d4313au128.to_be_bytes()
            }
            D3d9 => id == 0xcacbbd81d4646d42ae8dad0147f4275cu128.to_be_bytes(),
            Device9 => id == 0x963b22d07abffd4392bda43b0d82b9ebu128.to_be_bytes(),
            CubeTexture9 => id == 0x812ff3ff53d93a47922393d652aba93fu128.to_be_bytes(),
            VolumeTexture9 => id == 0x6c52182589e71141a7b947ef328d13e6u128.to_be_bytes(),
            Volume9 => id == 0xe616f424671fa74ab88ed33f6f3128a1u128.to_be_bytes(),
            Texture9 => id == 0x2712c385e53d004f9b3af11ac38c18b5u128.to_be_bytes(),
            Surface9 => id == 0x3aaffb0cf69f9a4299b3a2796af8b89bu128.to_be_bytes(),
            Vertices9 => id == 0xb5b14bb670fdf64dbf9119d0a12455e3u128.to_be_bytes(),
            Indices9 => id == 0x5ed69d7cf7d32945acee785830acde35u128.to_be_bytes(),
            D3d => id == 0xdae8d91d771c404db0cf98fefdff9512u128.to_be_bytes(),
            Surface => id == 0xcaeb6eb926b3a54e882f2ff5bae021ddu128.to_be_bytes(),
            Vertices => id == 0xc7eaee8af905d444b591000b0df1cb95u128.to_be_bytes(),
            Indices => id == 0x9a9c680e3d05a0449d92db0e3d750f86u128.to_be_bytes(),
            Texture => id == 0x75d5cde46628014fb12e7eece1ec9358u128.to_be_bytes(),
            Device => id == 0xdfe58573e88fd54186b6d7b48547b6cfu128.to_be_bytes(),
            Sound => {
                id == 0x937e0ac595f334489ef67fa99de50966u128.to_be_bytes()
                    || id == 0x83fa9a278149ce11a5210020af0be560u128.to_be_bytes()
            }
            Buffer => {
                id == 0x49a425682475824d920f50e36ab3ab1eu128.to_be_bytes()
                    || id == 0x85fa9a278149ce11a5210020af0be560u128.to_be_bytes()
            }
            Notify => id == IID_NOTIFY,
            InputDevice => id == 0x8010d45415dc3348a41b748f73a38179u128.to_be_bytes(),
            Input => id == 0x308079bf3a48a24daa995d64ed369700u128.to_be_bytes(),
            Draw1 => true,
            Draw => true,
            DdSurface => true,
            DdPalette => true,
            DdClipper => true,
        }
    }
}
struct Object {
    kind: Interface,
    refs: u32,
}
struct InputState {
    acquired: bool,
    size: u32,
    // Relative axes belong to each mouse, consumed only by a valid read.
    mouse: Option<[i32; 3]>,
}
pub(crate) struct DirectX {
    tables: BTreeMap<Interface, u32>,
    objects: BTreeMap<u32, Object>,
    pub keys: [u8; 256],
    devices: BTreeMap<u32, InputState>,
    pub render: d3d::Render,
    gl: gl::Wgl,
    ddraw: ddraw::DDrawState,
    audio: sound::Audio,
}
impl Default for DirectX {
    fn default() -> Self {
        Self {
            tables: BTreeMap::new(),
            objects: BTreeMap::new(),
            keys: [0; 256],
            devices: BTreeMap::new(),
            render: Default::default(),
            gl: Default::default(),
            ddraw: Default::default(),
            audio: Default::default(),
        }
    }
}
pub(crate) fn argc(dll: &str, name: &str) -> Option<u32> {
    match (dll, name) {
        ("d3d8.dll", "Direct3DCreate8") | ("d3d9.dll", "Direct3DCreate9") => Some(1),
        ("d3d9.dll", "Direct3DCreate9Ex") => Some(2),
        ("ddraw.dll", "DirectDrawCreate") => Some(3),
        ("ddraw.dll", "DirectDrawCreateEx") => Some(4),
        ("dinput8.dll", "DirectInput8Create") => Some(5),
        ("dsound.dll", "DirectSoundCreate" | "DirectSoundCreate8" | "#1" | "#11") => Some(3),
        _ => {
            let (kind, method) = name.split_once("::")?;
            let kind = Interface::parse(kind)?;
            if kind.dll() != dll {
                return None;
            }
            kind.methods()
                .iter()
                .find(|(k, _)| *k == method)
                .map(|(_, n)| *n)
        }
    }
}
impl Machine {
    fn allocate(&mut self, size: u32) -> Result<u32> {
        let p = self.heap.alloc(&mut self.memory, size, true)?;
        if p == 0 {
            return Err(format!("DirectX allocation failed ({size} bytes)"));
        }
        Ok(p)
    }
    fn object(&mut self, kind: Interface) -> Result<u32> {
        self.try_object(kind)?
            .ok_or_else(|| "DirectX object allocation failed".into())
    }
    fn try_object(&mut self, kind: Interface) -> Result<Option<u32>> {
        let table = if let Some(t) = self.dx.tables.get(&kind) {
            *t
        } else {
            let table = self
                .heap
                .alloc(&mut self.memory, kind.methods().len() as u32 * 4, true)?;
            if table == 0 {
                return Ok(None);
            }
            for (i, (method, _)) in kind.methods().iter().enumerate() {
                let addr = self
                    .imports
                    .bind(kind.dll(), &format!("{}::{method}", kind.name()))?;
                self.memory.write_u32(table + 4 * i as u32, addr)?;
            }
            self.dx.tables.insert(kind, table);
            table
        };
        let p = self.heap.alloc(&mut self.memory, 4, true)?;
        if p == 0 {
            return Ok(None);
        }
        self.memory.write_u32(p, table)?;
        self.dx.objects.insert(p, Object { kind, refs: 1 });
        Ok(Some(p))
    }
    fn give(&mut self, kind: Interface, out: u32) -> Result<u32> {
        self.memory.write_u32(out, 0)?;
        let p = self.object(kind)?;
        self.memory.write_u32(out, p)?;
        Ok(p)
    }
    fn retain(&mut self, h: u32) -> Result<u32> {
        let o = self.dx.objects.get_mut(&h).ok_or("stale COM reference")?;
        o.refs = o.refs.checked_add(1).ok_or("reference overflow")?;
        Ok(o.refs)
    }
    fn release(&mut self, h: u32) -> Result<u32> {
        let o = self.dx.objects.get_mut(&h).ok_or("stale COM reference")?;
        o.refs -= 1;
        if o.refs > 0 {
            return Ok(o.refs);
        }
        let query = o.kind == Query9;
        self.dx.objects.remove(&h);
        if query {
            self.release(self.dx.render.device)?;
        }
        self.dx.devices.remove(&h);
        self.dx.render.shaders.remove(h);
        self.dx.render.declarations.remove(&h);
        self.drop_device(h)?;
        self.drop_resource(h)?;
        self.drop_buffer(h)?;
        self.drop_ddraw(h);
        self.heap.free(h);
        Ok(0)
    }
    pub fn mouse_motion(&mut self, dx: i32, dy: i32) {
        self.mouse_delta([dx, dy, 0]);
    }
    pub(crate) fn mouse_delta(&mut self, delta: [i32; 3]) {
        for d in self.dx.devices.values_mut().filter(|d| d.acquired) {
            if let Some(axes) = &mut d.mouse {
                for (v, add) in axes.iter_mut().zip(delta) {
                    *v = v.saturating_add(add);
                }
            }
        }
    }
    pub fn set_key(&mut self, vk: u32, scan: u8, down: bool) {
        self.dx.keys[scan as usize] = if down { 128 } else { 0 };
        if vk < 256 {
            let mask = 1 << (vk % 8);
            let b = &mut self.win.keys[vk as usize / 8];
            *b = (*b & !mask) | if down { mask } else { 0 };
        }
    }
    pub fn frame_count(&self) -> u64 {
        self.dx.render.frames
    }
}
pub(crate) fn dispatch(m: &mut Machine, name: &str, args: &[u32]) -> Result<crate::bridge::Action> {
    if matches!(
        name,
        "IDirectDraw::EnumDisplayModes" | "IDirectDraw7::EnumDisplayModes"
    ) {
        return ddraw::enumerate(m, name, args);
    }
    invoke(m, name, args).map(crate::bridge::Action::Return)
}

fn invoke(m: &mut Machine, name: &str, a: &[u32]) -> Result<u32> {
    let h = a[0];
    match name {
        "Direct3DCreate9Ex" => {
            if a[1] == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[1], 0)?;
            if !matches!(h & 0x7fff_ffff, 31 | 32) {
                return Ok(INVALID);
            }
            m.give(D3d9Ex, a[1])?;
            return Ok(0);
        }
        "Direct3DCreate9" => {
            return if matches!(h & 0x7fff_ffff, 31 | 32) {
                m.object(D3d9)
            } else {
                Ok(0)
            }
        }
        "Direct3DCreate8" => return m.object(D3d),
        "DirectDrawCreate" => {
            m.give(Draw1, a[1])?;
            return Ok(0);
        }
        "DirectDrawCreateEx" => {
            m.give(Draw, a[1])?;
            return Ok(0);
        }
        "DirectInput8Create" => {
            if !Input.supports(m.memory.bytes(a[2], 16)?) {
                return Ok(NO_INTERFACE);
            }
            m.give(Input, a[3])?;
            return Ok(0);
        }
        "DirectSoundCreate" | "DirectSoundCreate8" | "#1" | "#11" => {
            m.give(Sound, a[1])?;
            return Ok(0);
        }
        _ => {}
    }
    let (interface, method) = name.split_once("::").ok_or("expected COM method")?;
    let kind =
        m.dx.objects
            .get(&h)
            .ok_or_else(|| format!("invalid this {h:#x}"))?
            .kind;
    if kind.name() != interface {
        return Err("mismatched COM object".into());
    }
    match method {
        "QueryInterface" => {
            let iid = m.memory.bytes(a[1], 16)?.to_vec();
            if kind == Buffer && iid == IID_NOTIFY {
                m.retain(h)?;
                let obj = m.give(Notify, a[2])?;
                m.dx.audio.notify_owner.insert(obj, h);
                return Ok(0);
            }
            if kind == Notify && Buffer.supports(&iid) {
                let owner = *m
                    .dx
                    .audio
                    .notify_owner
                    .get(&h)
                    .ok_or("stale notify owner")?;
                m.retain(owner)?;
                m.memory.write_u32(a[2], owner)?;
                return Ok(0);
            }
            if kind == Draw1
                && iid
                    == [
                        0xc0, 0x5e, 0xe6, 0x15, 0x9c, 0x3b, 0xd2, 0x11, 0xb9, 0x2f, 0x00, 0x60,
                        0x97, 0x97, 0xea, 0x5b,
                    ]
            {
                m.give(Draw, a[2])?;
                return Ok(0);
            }
            let ok = kind.supports(&iid);
            m.memory.write_u32(a[2], if ok { h } else { 0 })?;
            if ok {
                m.retain(h)?;
                return Ok(0);
            }
            return Ok(NO_INTERFACE);
        }
        "AddRef" => return m.retain(h),
        "Release" => return m.release(h),
        _ => {}
    }
    match kind {
        Input | InputDevice => match method {
            "CreateDevice" => {
                let guid = m.memory.bytes(a[1], 16)?;
                let mouse = guid == SYS_MOUSE;
                if !mouse && guid != SYS_KEYBOARD {
                    m.memory.write_u32(a[2], 0)?;
                    return Ok(0x80070037);
                }
                let device = m.give(InputDevice, a[2])?;
                m.dx.devices.insert(
                    device,
                    InputState {
                        acquired: false,
                        size: if mouse { 16 } else { 256 },
                        mouse: mouse.then_some([0; 3]),
                    },
                );
            }
            "EnumDevices" => {
                if !matches!(a[1], 4 | 0x14) {
                    return Err("keyboard enumeration callback not implemented".into());
                }
            } // no joysticks
            "SetDataFormat" => {
                let d = m.dx.devices.get_mut(&h).ok_or("unknown input device")?;
                let size = m
                    .memory
                    .read_u32(a[1].checked_add(12).ok_or("bad input format")?)?;
                if !matches!((d.mouse.is_some(), size), (true, 16 | 20) | (false, 256)) {
                    return Ok(0x80070057);
                }
                d.size = size;
            }
            "SetCooperativeLevel" => {
                if a[2] & 15 == 0 {
                    return Ok(0x80070057);
                }
            }
            "Acquire" | "Unacquire" => {
                let d = m.dx.devices.get_mut(&h).ok_or("unknown input device")?;
                d.acquired = method == "Acquire";
                if !d.acquired {
                    if let Some(axes) = &mut d.mouse {
                        *axes = [0; 3];
                    }
                }
            }
            "GetDeviceState" => {
                let d = m.dx.devices.get_mut(&h).ok_or("unknown input device")?;
                if !d.acquired {
                    return Ok(0x8007000c);
                }
                if a[1] != d.size {
                    return Ok(0x80070057);
                }
                if let Some(axes) = &mut d.mouse {
                    let data = m.memory.bytes_mut(a[2], d.size as usize)?;
                    for (out, axis) in data[..12].as_chunks_mut::<4>().0.iter_mut().zip(*axes) {
                        out.copy_from_slice(&axis.to_le_bytes());
                    }
                    data[12..].fill(0);
                    for (out, vk) in data[12..].iter_mut().zip([1, 2, 4, 5, 6]) {
                        if m.win.keys[0] & (1 << vk) != 0 {
                            *out = 0x80;
                        }
                    }
                    *axes = [0; 3];
                } else {
                    m.memory.write(a[2], &m.dx.keys)?;
                }
            }
            "Poll" => return Ok(1),
            "GetDeviceStatus" => return Ok(0x8007000c),
            _ => return Err(format!("unimplemented {name}")),
        },
        Sound | Buffer | Notify => return sound::invoke(m, method, a),
        Draw1 | Draw | DdSurface | DdPalette | DdClipper => {
            return ddraw::invoke(m, kind, method, a)
        }
        Declaration9 => return declaration::invoke(m, method, a),
        VertexShader9 | PixelShader9 => return shader::invoke(m, kind, method, a),
        D3d9Ex | Device9Ex => return ex::invoke(m, kind, method, a),
        Query9 | D3d9 | Device9 | Texture9 | CubeTexture9 | VolumeTexture9 | Volume9 | Surface9
        | Vertices9 | Indices9 => return d3d9::invoke(m, kind, method, a),
        _ => return d3d::invoke(m, kind, method, a),
    }
    Ok(0)
}
